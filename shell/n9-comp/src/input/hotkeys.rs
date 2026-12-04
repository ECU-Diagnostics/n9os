//! Сочетания физической клавиатуры (USB-OTG/BT), которые обрабатывает композитор.
//!
//! Чистая машина состояний без smithay: на вход evdev-код, нажатие/отпускание и
//! признак блокировки; на выход вердикт (отдать клиенту или съесть) и действие.
//! Окно здесь не упоминается: «закрыть» и «предыдущее» относятся к активному окну,
//! а не к «единственному», так что оконный режим позже ничего не ломает.
//!
//! - Alt+Tab: экран «Задачи» оболочки (повтор закрывает). Alt+Shift+Tab: сразу
//!   предыдущее окно. Tab клиенту не доходит ни нажатием, ни отпусканием.
//! - Alt+F4: закрыть активное окно.
//! - Super нажат и отпущен без других клавиш: меню приложений.
//!   Сам Super клиенту отдаётся (сочетания с ним остаются у приложений).
//! - На экране блокировки ничего из этого не срабатывает.

pub const KEY_TAB: u32 = 15;
pub const KEY_LEFTSHIFT: u32 = 42;
pub const KEY_RIGHTSHIFT: u32 = 54;
pub const KEY_LEFTALT: u32 = 56;
pub const KEY_F4: u32 = 62;
pub const KEY_RIGHTALT: u32 = 100;
pub const KEY_LEFTMETA: u32 = 125;
pub const KEY_RIGHTMETA: u32 = 126;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotAction {
    /// Alt+Tab.
    Overview,
    /// Alt+Shift+Tab.
    PrevWindow,
    /// Alt+F4.
    CloseWindow,
    /// Super отпущен «чистым».
    Menu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Forward,
    Consume,
}

#[derive(Default)]
pub struct Hotkeys {
    alt: [bool; 2],
    shift: [bool; 2],
    meta: [bool; 2],
    /// С нажатия Super не было других клавиш.
    meta_clean: bool,
    /// Клавиши, нажатие которых съедено: их отпускание тоже съедается.
    eaten: Vec<u32>,
}

fn side(code: u32, left: u32) -> usize {
    usize::from(code != left)
}

impl Hotkeys {
    pub const fn new() -> Self {
        Self {
            alt: [false; 2],
            shift: [false; 2],
            meta: [false; 2],
            meta_clean: false,
            eaten: Vec::new(),
        }
    }

    fn alt(&self) -> bool {
        self.alt[0] || self.alt[1]
    }
    fn shift(&self) -> bool {
        self.shift[0] || self.shift[1]
    }
    fn meta(&self) -> bool {
        self.meta[0] || self.meta[1]
    }

    pub fn on_key(&mut self, code: u32, pressed: bool, locked: bool) -> (Verdict, Option<HotAction>) {
        // Отпускание съеденной клавиши съедаем всегда, в том числе после блокировки.
        if !pressed {
            if let Some(i) = self.eaten.iter().position(|k| *k == code) {
                self.eaten.swap_remove(i);
                return (Verdict::Consume, None);
            }
        }
        match code {
            KEY_LEFTALT | KEY_RIGHTALT => {
                self.alt[side(code, KEY_LEFTALT)] = pressed;
                (Verdict::Forward, None)
            }
            KEY_LEFTSHIFT | KEY_RIGHTSHIFT => {
                self.shift[side(code, KEY_LEFTSHIFT)] = pressed;
                (Verdict::Forward, None)
            }
            KEY_LEFTMETA | KEY_RIGHTMETA => {
                let was = self.meta();
                self.meta[side(code, KEY_LEFTMETA)] = pressed;
                if pressed {
                    if !was {
                        self.meta_clean = true;
                    }
                    return (Verdict::Forward, None);
                }
                let fire = self.meta_clean && !self.meta() && !locked;
                if !self.meta() {
                    self.meta_clean = false;
                }
                (Verdict::Forward, fire.then_some(HotAction::Menu))
            }
            _ => {
                if !pressed {
                    return (Verdict::Forward, None);
                }
                self.meta_clean = false;
                if locked || !self.alt() {
                    return (Verdict::Forward, None);
                }
                let action = match code {
                    KEY_TAB if self.shift() => HotAction::PrevWindow,
                    KEY_TAB => HotAction::Overview,
                    KEY_F4 => HotAction::CloseWindow,
                    _ => return (Verdict::Forward, None),
                };
                // Повторное нажатие без отпускания (виртуальные устройства): действие не повторяем.
                if self.eaten.contains(&code) {
                    return (Verdict::Consume, None);
                }
                self.eaten.push(code);
                (Verdict::Consume, Some(action))
            }
        }
    }

    /// Сброс при потере клавиатуры/блокировке: залипшие модификаторы не должны жить дальше.
    pub fn reset(&mut self) {
        let eaten = std::mem::take(&mut self.eaten);
        *self = Self::new();
        self.eaten = eaten;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap(h: &mut Hotkeys, code: u32, locked: bool) -> (Verdict, Option<HotAction>) {
        let down = h.on_key(code, true, locked);
        let up = h.on_key(code, false, locked);
        assert_eq!(up.0, down.0, "нажатие и отпускание одной клавиши обязаны совпадать");
        down
    }

    #[test]
    fn alt_tab_opens_overview_and_eats_tab() {
        let mut h = Hotkeys::new();
        assert_eq!(h.on_key(KEY_LEFTALT, true, false), (Verdict::Forward, None));
        assert_eq!(tap(&mut h, KEY_TAB, false), (Verdict::Consume, Some(HotAction::Overview)));
        assert_eq!(h.on_key(KEY_LEFTALT, false, false), (Verdict::Forward, None));
    }

    #[test]
    fn alt_shift_tab_goes_to_previous_window() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_RIGHTALT, true, false);
        h.on_key(KEY_RIGHTSHIFT, true, false);
        assert_eq!(tap(&mut h, KEY_TAB, false), (Verdict::Consume, Some(HotAction::PrevWindow)));
    }

    #[test]
    fn plain_tab_reaches_the_app() {
        let mut h = Hotkeys::new();
        assert_eq!(tap(&mut h, KEY_TAB, false), (Verdict::Forward, None));
        h.on_key(KEY_LEFTSHIFT, true, false);
        assert_eq!(tap(&mut h, KEY_TAB, false), (Verdict::Forward, None));
    }

    #[test]
    fn alt_released_first_still_eats_tab_release() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTALT, true, false);
        h.on_key(KEY_TAB, true, false);
        h.on_key(KEY_LEFTALT, false, false);
        assert_eq!(h.on_key(KEY_TAB, false, false), (Verdict::Consume, None));
        // после этого Tab снова обычная клавиша
        assert_eq!(tap(&mut h, KEY_TAB, false), (Verdict::Forward, None));
    }

    #[test]
    fn alt_f4_closes_window() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTALT, true, false);
        assert_eq!(tap(&mut h, KEY_F4, false), (Verdict::Consume, Some(HotAction::CloseWindow)));
        let mut g = Hotkeys::new();
        assert_eq!(tap(&mut g, KEY_F4, false), (Verdict::Forward, None));
    }

    #[test]
    fn other_alt_combos_are_forwarded() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTALT, true, false);
        assert_eq!(tap(&mut h, 30, false), (Verdict::Forward, None));
    }

    #[test]
    fn lone_super_opens_menu_on_release() {
        let mut h = Hotkeys::new();
        assert_eq!(h.on_key(KEY_LEFTMETA, true, false), (Verdict::Forward, None));
        assert_eq!(h.on_key(KEY_LEFTMETA, false, false), (Verdict::Forward, Some(HotAction::Menu)));
        // второй раз тоже
        h.on_key(KEY_RIGHTMETA, true, false);
        assert_eq!(h.on_key(KEY_RIGHTMETA, false, false).1, Some(HotAction::Menu));
    }

    #[test]
    fn super_with_other_key_does_not_open_menu() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTMETA, true, false);
        assert_eq!(tap(&mut h, 18, false), (Verdict::Forward, None)); // Super+E
        assert_eq!(h.on_key(KEY_LEFTMETA, false, false).1, None);
    }

    #[test]
    fn two_supers_fire_once_after_last_release() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTMETA, true, false);
        h.on_key(KEY_RIGHTMETA, true, false);
        assert_eq!(h.on_key(KEY_LEFTMETA, false, false).1, None);
        assert_eq!(h.on_key(KEY_RIGHTMETA, false, false).1, Some(HotAction::Menu));
    }

    #[test]
    fn nothing_fires_on_lock_screen() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTALT, true, true);
        assert_eq!(tap(&mut h, KEY_TAB, true), (Verdict::Forward, None));
        assert_eq!(tap(&mut h, KEY_F4, true), (Verdict::Forward, None));
        h.on_key(KEY_LEFTMETA, true, true);
        assert_eq!(h.on_key(KEY_LEFTMETA, false, true).1, None);
    }

    #[test]
    fn lock_in_the_middle_does_not_leak_tab_release() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTALT, true, false);
        h.on_key(KEY_TAB, true, false);
        // экран заблокировался, пока Tab держат
        assert_eq!(h.on_key(KEY_TAB, false, true), (Verdict::Consume, None));
    }

    #[test]
    fn repeated_press_does_not_repeat_action() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTALT, true, false);
        assert_eq!(h.on_key(KEY_TAB, true, false).1, Some(HotAction::Overview));
        assert_eq!(h.on_key(KEY_TAB, true, false), (Verdict::Consume, None));
    }

    #[test]
    fn reset_clears_stuck_modifiers() {
        let mut h = Hotkeys::new();
        h.on_key(KEY_LEFTALT, true, false);
        h.reset();
        assert_eq!(tap(&mut h, KEY_TAB, false), (Verdict::Forward, None));
    }
}
