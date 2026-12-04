//! Прокрутка пальцем в терминалах.
//!
//! VTE (Ptyxis) и Konsole понимают перетаскивание пальцем как выделение, а не прокрутку.
//! В окне терминала вертикальный свайп одного пальца превращается в прокрутку: клиенту
//! уходит `wl_touch.cancel`, дальше — `wl_pointer.axis` с источником `finger`.
//! Тап и долгое нажатие (выделение) остаются касаниями.

use std::cell::RefCell;

/// app_id терминалов, где свайп = прокрутка.
const TERMINAL_APP_IDS: &[&str] = &[
    "org.gnome.Ptyxis",
    "org.gnome.Ptyxis.Devel",
    "org.kde.konsole",
    "org.kde.qmlkonsole",
    "org.gnome.Console",
    "foot",
    "footclient",
    "Alacritty",
    "kitty",
    "com.mitchellh.ghostty",
    "org.wezfurlong.wezterm",
];

/// Сдвиг больше этого (dp) по вертикали — начало прокрутки.
const SLOP_DP: f64 = 12.0;
/// Палец простоял дольше без сдвига — это выделение, прокрутку не включаем.
const HOLD_MS: u32 = 400;

pub fn is_terminal(app_id: &str) -> bool {
    TERMINAL_APP_IDS.contains(&app_id)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Обычное касание: отдать клиенту.
    Forward,
    /// Порог пройден: отменить касание у клиента и прокрутить на `dy`.
    Start(f64),
    /// Продолжение прокрутки.
    Scroll(f64),
}

#[derive(Default)]
struct Track {
    slot: i32,
    x: f64,
    y: f64,
    last_y: f64,
    down_ms: u32,
    /// Палец в терминале, один, ещё может стать прокруткой.
    eligible: bool,
    active: bool,
}

thread_local! {
    static TRACK: RefCell<Option<Track>> = const { RefCell::new(None) };
}

/// Первый палец жеста.
pub fn begin(slot: i32, x: f64, y: f64, time_ms: u32, terminal: bool) {
    TRACK.with(|t| {
        *t.borrow_mut() = Some(Track {
            slot,
            x,
            y,
            last_y: y,
            down_ms: time_ms,
            eligible: terminal,
            active: false,
        });
    });
}

/// Второй палец: жест уже не прокрутка одним пальцем (если она ещё не началась).
pub fn extra_finger() {
    TRACK.with(|t| {
        if let Some(track) = t.borrow_mut().as_mut() {
            if !track.active {
                track.eligible = false;
            }
        }
    });
}

pub fn motion(slot: i32, x: f64, y: f64, time_ms: u32) -> Step {
    TRACK.with(|t| {
        let mut t = t.borrow_mut();
        let Some(track) = t.as_mut().filter(|track| track.slot == slot) else {
            return Step::Forward;
        };
        if track.active {
            let dy = y - track.last_y;
            track.last_y = y;
            return Step::Scroll(dy);
        }
        if !track.eligible {
            return Step::Forward;
        }
        let (dx, dy) = (x - track.x, y - track.y);
        if dx.hypot(dy) <= SLOP_DP {
            return Step::Forward;
        }
        // Первый сдвиг решает: горизонталь или долгое нажатие — касание до конца жеста.
        track.eligible = false;
        if dy.abs() < dx.abs() || time_ms.wrapping_sub(track.down_ms) > HOLD_MS {
            return Step::Forward;
        }
        track.active = true;
        track.last_y = y;
        Step::Start(dy)
    })
}

/// Подъём пальца: `true`, если это была прокрутка (клиенту `up` не нужен, нужен axis stop).
pub fn up(slot: i32) -> bool {
    TRACK.with(|t| {
        let mut t = t.borrow_mut();
        match t.as_ref() {
            Some(track) if track.slot == slot => t.take().is_some_and(|track| track.active),
            _ => false,
        }
    })
}

/// Жест отобран навигацией или отменён. `true`, если шла прокрутка.
pub fn abort() -> bool {
    TRACK.with(|t| t.borrow_mut().take().is_some_and(|track| track.active))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_swipe_in_terminal_scrolls() {
        begin(0, 100.0, 500.0, 1000, true);
        assert_eq!(motion(0, 101.0, 495.0, 1020), Step::Forward);
        assert_eq!(motion(0, 102.0, 480.0, 1040), Step::Start(-20.0));
        assert_eq!(motion(0, 102.0, 450.0, 1060), Step::Scroll(-30.0));
        assert!(up(0));
        assert_eq!(motion(0, 102.0, 400.0, 1080), Step::Forward);
    }

    #[test]
    fn tap_and_non_terminal_stay_touch() {
        begin(0, 100.0, 500.0, 1000, true);
        assert_eq!(motion(0, 103.0, 504.0, 1050), Step::Forward);
        assert!(!up(0));
        begin(0, 100.0, 500.0, 1000, false);
        assert_eq!(motion(0, 100.0, 400.0, 1050), Step::Forward);
        assert!(!up(0));
    }

    #[test]
    fn long_press_or_horizontal_drag_selects() {
        begin(0, 100.0, 500.0, 1000, true);
        assert_eq!(motion(0, 100.0, 450.0, 1500), Step::Forward);
        assert_eq!(motion(0, 100.0, 300.0, 1600), Step::Forward);
        assert!(!up(0));
        begin(0, 100.0, 500.0, 1000, true);
        assert_eq!(motion(0, 160.0, 490.0, 1050), Step::Forward);
        assert_eq!(motion(0, 160.0, 300.0, 1100), Step::Forward);
        assert!(!up(0));
    }

    #[test]
    fn second_finger_disables_scroll() {
        begin(0, 100.0, 500.0, 1000, true);
        extra_finger();
        assert_eq!(motion(0, 100.0, 400.0, 1050), Step::Forward);
        assert!(!abort());
    }
}
