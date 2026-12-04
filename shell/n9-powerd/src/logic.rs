//! Чистая машина состояний кнопок и простоя. Время — явные миллисекунды (моки в тестах).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Power,
    VolUp,
    VolDown,
    BrightUp,
    BrightDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    None,
    /// Входящий звонок звонит (или ожидает).
    Ringing,
    /// Исходящий набор / разговор / удержание.
    Active,
}

#[derive(Debug, Clone, PartialEq)]
pub enum In {
    /// value: 0 — отпущена, 1 — нажата, 2 — автоповтор.
    Key { key: Key, value: i32 },
    Tick,
    IdleDim,
    IdleOff,
    IdleResume,
    Call(CallState),
    /// Есть ли блокирующий idle-inhibitor (logind/wayland).
    IdleInhibited(bool),
    /// Запрос на смену состояния экрана (метод DBus).
    ReqScreen(bool),
    /// Сообщение композитора о фактическом состоянии экрана.
    ScreenReported(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    ScreenOff,
    ScreenOn,
    Lock,
    /// Сигнал PowerKey (долгое нажатие) для меню питания.
    PowerKey,
    /// Изменить громкость на N процентов (знак — направление).
    Volume(i32),
    /// Изменить яркость на N процентных пунктов (знак — направление).
    Brightness(i32),
    /// Заглушить звонок.
    MuteRinger,
    Dim,
    Undim,
    /// Перезапустить таймеры простоя композитора.
    RearmIdle,
}

#[derive(Debug, Clone)]
pub struct LogicCfg {
    pub long_press_ms: u64,
    pub volume_step: i32,
}

pub struct Logic {
    cfg: LogicCfg,
    pub screen_on: bool,
    pub dimmed: bool,
    power_down_at: Option<u64>,
    /// Короткое действие уже сделано (пробуждение или MuteRinger): отпускание экран не гасит.
    release_eaten: bool,
    /// Это удержание не может стать меню питания (входящий — только MuteRinger).
    long_blocked: bool,
    long_fired: bool,
    call: CallState,
    inhibited: bool,
}

// Не поле LogicCfg: ctl собирает конфиг литералом.
const BRIGHTNESS_STEP: i32 = 10;

impl Logic {
    pub fn new(cfg: LogicCfg) -> Logic {
        Logic {
            cfg,
            screen_on: true,
            dimmed: false,
            power_down_at: None,
            release_eaten: false,
            long_blocked: false,
            long_fired: false,
            call: CallState::None,
            inhibited: false,
        }
    }

    /// Момент (мс), когда нужно вызвать Tick, если ничего больше не произойдёт.
    pub fn deadline(&self) -> Option<u64> {
        match self.power_down_at {
            // Пробуждение съедает только отпускание: дедлайн долгого нажатия остаётся.
            Some(t) if !self.long_blocked && !self.long_fired => {
                Some(t.saturating_add(self.cfg.long_press_ms))
            }
            _ => None,
        }
    }

    fn idle_blocked(&self) -> bool {
        self.inhibited || self.call != CallState::None
    }

    fn screen_off_lock(&mut self, out: &mut Vec<Out>) {
        out.push(Out::Lock);
        out.push(Out::ScreenOff);
        self.screen_on = false;
        self.dimmed = false;
    }

    fn screen_on_cmd(&mut self, out: &mut Vec<Out>) {
        out.push(Out::ScreenOn);
        out.push(Out::RearmIdle);
        self.screen_on = true;
        self.dimmed = false;
    }

    /// value==1 при выключенном экране будит на уже закрытый локскрин. Автоповтор — нет.
    fn wake_if_off_press(&mut self, value: i32, out: &mut Vec<Out>) {
        if value == 1 && !self.screen_on {
            self.screen_on_cmd(out);
        }
    }

    pub fn handle(&mut self, now: u64, input: In) -> Vec<Out> {
        let mut out = Vec::new();
        match input {
            In::Key { key: Key::Power, value } => match value {
                // Уже удерживается (автоповтор сюда не входит: он value==2). Не новое нажатие.
                1 if self.power_down_at.is_some() => {}
                1 => {
                    self.long_fired = false;
                    self.release_eaten = false;
                    self.long_blocked = false;
                    if self.call == CallState::Ringing {
                        // Входящий: один MuteRinger, без экрана и без меню.
                        out.push(Out::MuteRinger);
                        self.release_eaten = true;
                        self.long_blocked = true;
                    } else if !self.screen_on {
                        self.screen_on_cmd(&mut out);
                        // Отпускание съедено, долгое ещё можно.
                        self.release_eaten = true;
                    }
                    self.power_down_at = Some(now);
                }
                0 => {
                    let started = self.power_down_at.take();
                    let eaten = self.release_eaten;
                    let fired = self.long_fired;
                    let blocked = self.long_blocked;
                    self.release_eaten = false;
                    self.long_fired = false;
                    self.long_blocked = false;
                    if let Some(t0) = started {
                        let held = now.saturating_sub(t0);
                        if !blocked && !fired && held >= self.cfg.long_press_ms {
                            // Tick опоздал — долгое видно по отпусканию.
                            out.push(Out::PowerKey);
                        } else if !blocked && !eaten && !fired && self.screen_on {
                            self.screen_off_lock(&mut out);
                        }
                    }
                }
                // Автоповтор (2) и прочее не сбрасывают удержание.
                _ => {}
            },
            In::Key { key: key @ (Key::VolUp | Key::VolDown), value } if value == 1 || value == 2 => {
                if self.call == CallState::Ringing {
                    if value == 1 {
                        out.push(Out::MuteRinger);
                    }
                } else {
                    self.wake_if_off_press(value, &mut out);
                    let sign = if key == Key::VolUp { 1 } else { -1 };
                    out.push(Out::Volume(sign * self.cfg.volume_step));
                }
            }
            In::Key { key: key @ (Key::BrightUp | Key::BrightDown), value } if value == 1 || value == 2 => {
                // Входящий: только шаг яркости, без MuteRinger и без включения экрана.
                if self.call != CallState::Ringing {
                    self.wake_if_off_press(value, &mut out);
                }
                let sign = if key == Key::BrightUp { 1 } else { -1 };
                out.push(Out::Brightness(sign * BRIGHTNESS_STEP));
            }
            In::Key { .. } => {}
            In::Tick => {
                if let Some(t) = self.power_down_at {
                    if !self.long_blocked
                        && !self.long_fired
                        && now >= t.saturating_add(self.cfg.long_press_ms)
                    {
                        self.long_fired = true;
                        out.push(Out::PowerKey);
                    }
                }
            }
            In::IdleInhibited(b) => self.inhibited = b,
            In::Call(c) => {
                self.call = c;
                if c != CallState::None && self.dimmed {
                    self.dimmed = false;
                    out.push(Out::Undim);
                }
            }
            In::IdleDim => {
                if self.screen_on && !self.dimmed && !self.idle_blocked() {
                    self.dimmed = true;
                    out.push(Out::Dim);
                }
            }
            In::IdleOff => {
                if self.screen_on && !self.idle_blocked() {
                    self.screen_off_lock(&mut out);
                }
            }
            In::IdleResume => {
                // Прикосновение к выключенному экрану его не включает — только кнопка питания.
                if self.screen_on && self.dimmed {
                    self.dimmed = false;
                    out.push(Out::Undim);
                }
            }
            In::ReqScreen(on) => {
                if on && !self.screen_on {
                    self.screen_on_cmd(&mut out);
                } else if !on && self.screen_on {
                    out.push(Out::ScreenOff);
                    self.screen_on = false;
                    self.dimmed = false;
                }
            }
            In::ScreenReported(on) => {
                self.screen_on = on;
                if !on {
                    self.dimmed = false;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lg() -> Logic {
        Logic::new(LogicCfg { long_press_ms: 600, volume_step: 5 })
    }
    fn pwr(v: i32) -> In {
        In::Key { key: Key::Power, value: v }
    }

    #[test]
    fn short_press_screen_off_and_lock() {
        let mut l = lg();
        assert!(l.handle(0, pwr(1)).is_empty());
        assert_eq!(l.deadline(), Some(600));
        assert_eq!(l.handle(200, pwr(0)), vec![Out::Lock, Out::ScreenOff]);
        assert!(!l.screen_on);
        assert_eq!(l.deadline(), None);
        // Повторное отпускание ничего не добавляет.
        assert!(l.handle(201, pwr(0)).is_empty());
        assert!(!l.screen_on);
    }

    #[test]
    fn release_at_599_locks_at_600_is_menu() {
        let mut l = lg();
        l.handle(0, pwr(1));
        assert_eq!(l.handle(599, pwr(0)), vec![Out::Lock, Out::ScreenOff]);
        let mut l = lg();
        l.handle(0, pwr(1));
        assert_eq!(l.handle(600, pwr(0)), vec![Out::PowerKey]);
        assert!(l.screen_on);
        assert!(l.handle(601, pwr(0)).is_empty());
    }

    #[test]
    fn press_on_dark_screen_wakes_and_release_ignored() {
        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        let o = l.handle(1000, pwr(1));
        assert_eq!(o, vec![Out::ScreenOn, Out::RearmIdle]);
        // Короткое пробуждение съело отпускание, но дедлайн долгого жив.
        assert_eq!(l.deadline(), Some(1600));
        assert!(l.handle(1599, In::Tick).is_empty());
        assert!(l.handle(1599, pwr(0)).is_empty());
        assert!(l.screen_on);
        assert_eq!(l.deadline(), None);
        assert!(l.handle(1600, pwr(0)).is_empty());
    }

    #[test]
    fn wake_hold_tick_emits_power_key_once() {
        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        assert_eq!(l.handle(1000, pwr(1)), vec![Out::ScreenOn, Out::RearmIdle]);
        assert_eq!(l.deadline(), Some(1600));
        assert!(l.handle(1200, pwr(2)).is_empty());
        assert_eq!(l.deadline(), Some(1600));
        assert!(l.handle(1599, In::Tick).is_empty());
        assert_eq!(l.handle(1600, In::Tick), vec![Out::PowerKey]);
        assert!(l.handle(1700, In::Tick).is_empty());
        assert_eq!(l.deadline(), None);
        assert!(l.handle(2000, pwr(0)).is_empty());
        assert!(l.screen_on);
        // Следующее короткое — обычное гашение, флаги не залипли.
        assert!(l.handle(3000, pwr(1)).is_empty());
        assert_eq!(l.handle(3100, pwr(0)), vec![Out::Lock, Out::ScreenOff]);
    }

    #[test]
    fn wake_hold_missed_tick_power_key_on_release() {
        let mut l = lg();
        l.handle(0, In::ScreenReported(false));
        assert_eq!(l.handle(1000, pwr(1)), vec![Out::ScreenOn, Out::RearmIdle]);
        assert_eq!(l.handle(1700, pwr(0)), vec![Out::PowerKey]);
        assert!(l.screen_on);
        assert!(l.handle(1701, pwr(0)).is_empty());
    }

    #[test]
    fn long_press_emits_once_and_no_screen_off() {
        let mut l = lg();
        l.handle(0, pwr(1));
        assert!(l.handle(599, In::Tick).is_empty());
        assert_eq!(l.handle(600, In::Tick), vec![Out::PowerKey]);
        assert!(l.handle(700, In::Tick).is_empty());
        assert_eq!(l.deadline(), None);
        assert!(l.handle(2000, pwr(0)).is_empty());
        assert!(l.screen_on);
    }

    #[test]
    fn long_press_missed_tick_still_detected_on_release() {
        let mut l = lg();
        l.handle(0, pwr(1));
        assert_eq!(l.handle(900, pwr(0)), vec![Out::PowerKey]);
        assert!(l.screen_on);
    }

    #[test]
    fn power_autorepeat_ignored() {
        let mut l = lg();
        l.handle(0, pwr(1));
        assert!(l.handle(100, pwr(2)).is_empty());
        assert_eq!(l.deadline(), Some(600));
    }

    #[test]
    fn duplicate_press_while_held_does_not_reset_wake() {
        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        assert_eq!(l.handle(1000, pwr(1)), vec![Out::ScreenOn, Out::RearmIdle]);
        assert!(l.handle(1300, pwr(1)).is_empty());
        assert_eq!(l.deadline(), Some(1600));
        assert!(l.handle(1400, pwr(0)).is_empty());
        assert!(l.screen_on);
        let mut l = lg();
        l.handle(0, pwr(1));
        assert!(l.handle(100, pwr(1)).is_empty());
        assert_eq!(l.deadline(), Some(600));
        assert_eq!(l.handle(600, In::Tick), vec![Out::PowerKey]);
    }

    #[test]
    fn volume_steps_and_repeat() {
        let mut l = lg();
        let up = |v| In::Key { key: Key::VolUp, value: v };
        let dn = |v| In::Key { key: Key::VolDown, value: v };
        assert_eq!(l.handle(0, up(1)), vec![Out::Volume(5)]);
        assert_eq!(l.handle(300, up(2)), vec![Out::Volume(5)]);
        assert!(l.handle(400, up(0)).is_empty());
        assert_eq!(l.handle(500, dn(1)), vec![Out::Volume(-5)]);
    }

    #[test]
    fn brightness_steps_and_repeat() {
        let mut l = lg();
        let up = |v| In::Key { key: Key::BrightUp, value: v };
        let dn = |v| In::Key { key: Key::BrightDown, value: v };
        assert_eq!(l.handle(0, up(1)), vec![Out::Brightness(10)]);
        assert_eq!(l.handle(300, up(2)), vec![Out::Brightness(10)]);
        assert!(l.handle(400, up(0)).is_empty());
        assert_eq!(l.handle(500, dn(1)), vec![Out::Brightness(-10)]);
        assert_eq!(l.handle(600, dn(2)), vec![Out::Brightness(-10)]);
        assert!(l.handle(700, dn(0)).is_empty());
        assert!(l.screen_on);
        assert_eq!(l.deadline(), None);
    }

    #[test]
    fn dark_volume_wakes_on_press_repeat_is_step() {
        let mut l = lg();
        assert_eq!(l.handle(0, In::IdleOff), vec![Out::Lock, Out::ScreenOff]);
        let up = |v| In::Key { key: Key::VolUp, value: v };
        assert_eq!(
            l.handle(10, up(1)),
            vec![Out::ScreenOn, Out::RearmIdle, Out::Volume(5)]
        );
        assert_eq!(l.handle(20, up(2)), vec![Out::Volume(5)]);
        assert!(l.handle(30, up(0)).is_empty());
        assert!(l.screen_on);
        assert_eq!(l.deadline(), None);

        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        assert_eq!(l.handle(1, up(2)), vec![Out::Volume(5)]);
        assert!(!l.screen_on);
    }

    #[test]
    fn dark_brightness_wakes_on_press_repeat_is_step() {
        let mut l = lg();
        l.handle(0, In::ScreenReported(false));
        let dn = |v| In::Key { key: Key::BrightDown, value: v };
        assert_eq!(
            l.handle(10, dn(1)),
            vec![Out::ScreenOn, Out::RearmIdle, Out::Brightness(-10)]
        );
        assert_eq!(l.handle(20, dn(2)), vec![Out::Brightness(-10)]);
        assert!(l.handle(30, dn(0)).is_empty());
        assert!(l.screen_on);

        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        let up = |v| In::Key { key: Key::BrightUp, value: v };
        assert_eq!(l.handle(1, up(2)), vec![Out::Brightness(10)]);
        assert!(!l.screen_on);
    }

    #[test]
    fn active_call_dark_volume_and_brightness_wake() {
        let mut l = lg();
        l.handle(0, In::Call(CallState::Active));
        l.handle(1, In::ReqScreen(false));
        assert_eq!(
            l.handle(2, In::Key { key: Key::VolDown, value: 1 }),
            vec![Out::ScreenOn, Out::RearmIdle, Out::Volume(-5)]
        );
        l.handle(3, In::ScreenReported(false));
        assert_eq!(
            l.handle(4, In::Key { key: Key::BrightUp, value: 1 }),
            vec![Out::ScreenOn, Out::RearmIdle, Out::Brightness(10)]
        );
        assert_eq!(
            l.handle(5, In::Key { key: Key::BrightUp, value: 2 }),
            vec![Out::Brightness(10)]
        );
        assert!(l.screen_on);
    }

    #[test]
    fn dimmed_volume_and_brightness_are_step_only() {
        let mut l = lg();
        assert_eq!(l.handle(0, In::IdleDim), vec![Out::Dim]);
        assert_eq!(
            l.handle(1, In::Key { key: Key::VolDown, value: 1 }),
            vec![Out::Volume(-5)]
        );
        assert_eq!(
            l.handle(2, In::Key { key: Key::BrightUp, value: 2 }),
            vec![Out::Brightness(10)]
        );
        assert!(l.screen_on && l.dimmed);
    }

    #[test]
    fn volume_and_brightness_do_not_touch_power_hold() {
        let up = |v| In::Key { key: Key::VolUp, value: v };
        let bu = |v| In::Key { key: Key::BrightUp, value: v };
        let mut l = lg();
        l.handle(0, pwr(1));
        assert_eq!(l.handle(100, up(1)), vec![Out::Volume(5)]);
        assert_eq!(l.handle(200, bu(1)), vec![Out::Brightness(10)]);
        assert_eq!(l.handle(300, up(2)), vec![Out::Volume(5)]);
        assert_eq!(l.deadline(), Some(600));
        assert_eq!(l.handle(400, pwr(0)), vec![Out::Lock, Out::ScreenOff]);

        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        assert_eq!(l.handle(1000, pwr(1)), vec![Out::ScreenOn, Out::RearmIdle]);
        assert_eq!(l.handle(1100, up(1)), vec![Out::Volume(5)]);
        assert_eq!(l.handle(1200, bu(2)), vec![Out::Brightness(10)]);
        assert_eq!(l.deadline(), Some(1600));
        assert_eq!(l.handle(1600, In::Tick), vec![Out::PowerKey]);
        assert!(l.handle(1700, pwr(0)).is_empty());
        assert!(l.screen_on);
    }

    #[test]
    fn ringing_volume_mutes_once_not_volume() {
        let mut l = lg();
        l.handle(0, In::Call(CallState::Ringing));
        let up = |v| In::Key { key: Key::VolUp, value: v };
        let dn = |v| In::Key { key: Key::VolDown, value: v };
        assert_eq!(l.handle(1, up(1)), vec![Out::MuteRinger]);
        assert!(l.handle(2, up(2)).is_empty());
        assert!(l.handle(3, up(0)).is_empty());
        assert_eq!(l.handle(4, dn(1)), vec![Out::MuteRinger]);
        assert!(l.handle(5, dn(0)).is_empty());
        assert!(l.screen_on);
    }

    #[test]
    fn ringing_volume_on_dark_screen_mutes_without_wake() {
        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        l.handle(1, In::Call(CallState::Ringing));
        let up = |v| In::Key { key: Key::VolUp, value: v };
        let dn = |v| In::Key { key: Key::VolDown, value: v };
        assert_eq!(l.handle(2, up(1)), vec![Out::MuteRinger]);
        assert!(!l.screen_on);
        assert!(l.handle(3, up(2)).is_empty());
        assert!(l.handle(4, up(0)).is_empty());
        assert_eq!(l.handle(5, dn(1)), vec![Out::MuteRinger]);
        assert!(l.handle(6, dn(2)).is_empty());
        assert!(!l.screen_on);
        assert_eq!(l.deadline(), None);
    }

    #[test]
    fn ringing_brightness_is_step_without_mute_or_wake() {
        let mut l = lg();
        l.handle(0, In::Call(CallState::Ringing));
        let up = |v| In::Key { key: Key::BrightUp, value: v };
        let dn = |v| In::Key { key: Key::BrightDown, value: v };
        assert_eq!(l.handle(1, up(1)), vec![Out::Brightness(10)]);
        assert_eq!(l.handle(2, up(2)), vec![Out::Brightness(10)]);
        assert!(l.handle(3, up(0)).is_empty());
        assert!(l.screen_on);
        l.handle(4, In::ReqScreen(false));
        assert_eq!(l.handle(5, dn(1)), vec![Out::Brightness(-10)]);
        assert_eq!(l.handle(6, dn(2)), vec![Out::Brightness(-10)]);
        assert!(l.handle(7, dn(0)).is_empty());
        assert!(!l.screen_on);
        assert_eq!(l.deadline(), None);
    }

    #[test]
    fn ringing_power_mutes_instead_of_screen_off() {
        let mut l = lg();
        l.handle(0, In::Call(CallState::Ringing));
        assert_eq!(l.handle(10, pwr(1)), vec![Out::MuteRinger]);
        assert!(l.handle(50, pwr(2)).is_empty());
        assert_eq!(l.deadline(), None);
        assert!(l.handle(800, In::Tick).is_empty());
        assert!(l.handle(900, pwr(0)).is_empty());
        assert!(l.screen_on);
    }

    #[test]
    fn ringing_on_dark_screen_mutes_without_wake() {
        let mut l = lg();
        l.handle(0, In::ReqScreen(false));
        l.handle(1, In::Call(CallState::Ringing));
        assert_eq!(l.handle(10, pwr(1)), vec![Out::MuteRinger]);
        assert!(!l.screen_on);
        assert_eq!(l.deadline(), None);
        assert!(l.handle(700, In::Tick).is_empty());
        assert!(l.handle(800, pwr(0)).is_empty());
        assert!(!l.screen_on);
    }

    #[test]
    fn mute_press_stays_consumed_if_call_ends_while_held() {
        let mut l = lg();
        l.handle(0, In::Call(CallState::Ringing));
        assert_eq!(l.handle(10, pwr(1)), vec![Out::MuteRinger]);
        l.handle(20, In::Call(CallState::None));
        assert_eq!(l.deadline(), None);
        assert!(l.handle(800, In::Tick).is_empty());
        assert!(l.handle(900, pwr(0)).is_empty());
        assert!(l.screen_on);
    }

    #[test]
    fn active_call_power_is_normal_volume_changes() {
        let mut l = lg();
        l.handle(0, In::Call(CallState::Active));
        let up = |v| In::Key { key: Key::VolUp, value: v };
        assert_eq!(l.handle(1, up(1)), vec![Out::Volume(5)]);
        assert_eq!(l.handle(2, up(2)), vec![Out::Volume(5)]);
        assert!(l.handle(3, pwr(1)).is_empty());
        assert_eq!(l.handle(100, pwr(0)), vec![Out::Lock, Out::ScreenOff]);
        assert_eq!(l.handle(200, pwr(1)), vec![Out::ScreenOn, Out::RearmIdle]);
        assert_eq!(l.deadline(), Some(800));
        assert!(l.handle(300, pwr(0)).is_empty());
        assert!(l.screen_on);
        assert!(l.handle(400, pwr(1)).is_empty());
        assert_eq!(l.handle(1000, In::Tick), vec![Out::PowerKey]);
        assert!(l.handle(1100, pwr(0)).is_empty());
        assert!(l.screen_on);
    }

    #[test]
    fn dimmed_short_press_locks_long_press_keeps_screen() {
        let mut l = lg();
        assert_eq!(l.handle(0, In::IdleDim), vec![Out::Dim]);
        assert!(l.handle(1, pwr(1)).is_empty());
        assert_eq!(l.handle(100, pwr(0)), vec![Out::Lock, Out::ScreenOff]);
        assert!(!l.screen_on && !l.dimmed);

        let mut l = lg();
        l.handle(0, In::IdleDim);
        l.handle(1, pwr(1));
        assert_eq!(l.handle(601, In::Tick), vec![Out::PowerKey]);
        assert!(l.screen_on && l.dimmed);
        assert!(l.handle(700, pwr(0)).is_empty());
    }

    #[test]
    fn idle_dim_then_off_then_resume() {
        let mut l = lg();
        assert_eq!(l.handle(0, In::IdleDim), vec![Out::Dim]);
        assert!(l.dimmed);
        assert_eq!(l.handle(1, In::IdleResume), vec![Out::Undim]);
        assert_eq!(l.handle(2, In::IdleDim), vec![Out::Dim]);
        assert_eq!(l.handle(3, In::IdleOff), vec![Out::Lock, Out::ScreenOff]);
        assert!(!l.screen_on && !l.dimmed);
        // касание не будит выключенный экран
        assert!(l.handle(4, In::IdleResume).is_empty());
        assert!(!l.screen_on);
    }

    #[test]
    fn call_blocks_idle() {
        let mut l = lg();
        l.handle(0, In::Call(CallState::Active));
        assert!(l.handle(1, In::IdleDim).is_empty());
        assert!(l.handle(2, In::IdleOff).is_empty());
        assert!(l.screen_on);
        l.handle(3, In::Call(CallState::None));
        assert_eq!(l.handle(4, In::IdleOff), vec![Out::Lock, Out::ScreenOff]);
    }

    #[test]
    fn inhibitor_blocks_idle() {
        let mut l = lg();
        l.handle(0, In::IdleInhibited(true));
        assert!(l.handle(1, In::IdleOff).is_empty());
        l.handle(2, In::IdleInhibited(false));
        assert_eq!(l.handle(3, In::IdleOff), vec![Out::Lock, Out::ScreenOff]);
    }

    #[test]
    fn call_start_undims() {
        let mut l = lg();
        l.handle(0, In::IdleDim);
        assert_eq!(l.handle(1, In::Call(CallState::Ringing)), vec![Out::Undim]);
    }

    #[test]
    fn req_screen_idempotent() {
        let mut l = lg();
        assert!(l.handle(0, In::ReqScreen(true)).is_empty());
        assert_eq!(l.handle(1, In::ReqScreen(false)), vec![Out::ScreenOff]);
        assert!(l.handle(2, In::ReqScreen(false)).is_empty());
        assert_eq!(l.handle(3, In::ReqScreen(true)), vec![Out::ScreenOn, Out::RearmIdle]);
    }

    #[test]
    fn compositor_report_syncs_state() {
        let mut l = lg();
        l.handle(0, In::ScreenReported(false));
        assert_eq!(l.handle(1, pwr(1)), vec![Out::ScreenOn, Out::RearmIdle]);
    }
}
