//! Метка касаний для экранной клавиатуры: `$XDG_RUNTIME_DIR/n9-touch` = "down_ms up_ms tap".
//!
//! GTK/VTE шлют text-input enable на любое касание поля, в том числе на свайп прокрутки.
//! Клавиатура показывается снова только если касание было тапом (почти без сдвига, коротким).
//! Время — CLOCK_MONOTONIC в мс, общее для композитора и клавиатуры.

use std::cell::RefCell;

/// Сдвиг больше этого (dp) — прокрутка, не тап.
const TAP_SLOP_DP: f64 = 12.0;
/// Касание дольше — не тап (долгое нажатие = выделение).
const TAP_MAX_MS: u64 = 600;

struct Finger {
    slot: i32,
    x: f64,
    y: f64,
    down_ms: u64,
    moved: bool,
}

#[derive(Default)]
struct Marks {
    fingers: Vec<Finger>,
    down_ms: u64,
    up_ms: u64,
    tap: bool,
}

thread_local! {
    static MARKS: RefCell<Marks> = RefCell::new(Marks::default());
}

pub fn now_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: валидный указатель на timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
}

fn write(m: &Marks) {
    if cfg!(test) {
        return;
    }
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let _ = std::fs::write(format!("{dir}/n9-touch"), format!("{} {} {}\n", m.down_ms, m.up_ms, m.tap as u8));
}

pub fn down(slot: i32, x: f64, y: f64) {
    let now = now_ms();
    MARKS.with(|m| {
        let mut m = m.borrow_mut();
        m.fingers.retain(|f| f.slot != slot);
        m.fingers.push(Finger { slot, x, y, down_ms: now, moved: false });
        m.down_ms = now;
        write(&m);
    });
}

pub fn motion(slot: i32, x: f64, y: f64) {
    MARKS.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(f) = m.fingers.iter_mut().find(|f| f.slot == slot) {
            if (x - f.x).hypot(y - f.y) > TAP_SLOP_DP {
                f.moved = true;
            }
        }
    });
}

pub fn up(slot: i32) {
    let now = now_ms();
    MARKS.with(|m| {
        let mut m = m.borrow_mut();
        let Some(i) = m.fingers.iter().position(|f| f.slot == slot) else {
            return;
        };
        let f = m.fingers.swap_remove(i);
        if !m.fingers.is_empty() {
            return; // многопальцевый жест: решает последний палец, но тапом он уже не будет
        }
        m.tap = is_tap(&f, now);
        m.up_ms = now;
        write(&m);
    });
}

/// Касание отменено (TouchCancel) или забрано оболочкой: пальцы забыть, тапа нет.
pub fn cancel_all() {
    MARKS.with(|m| m.borrow_mut().fingers.clear());
}

fn is_tap(f: &Finger, now: u64) -> bool {
    !f.moved && now.saturating_sub(f.down_ms) <= TAP_MAX_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_vs_scroll_vs_long_press() {
        let f = Finger { slot: 0, x: 0.0, y: 0.0, down_ms: 1000, moved: false };
        assert!(is_tap(&f, 1200));
        assert!(!is_tap(&f, 1700));
        let f = Finger { moved: true, ..f };
        assert!(!is_tap(&f, 1100));
    }

    #[test]
    fn motion_beyond_slop_marks_scroll() {
        down(7, 100.0, 100.0);
        motion(7, 105.0, 104.0);
        MARKS.with(|m| assert!(!m.borrow().fingers[0].moved));
        motion(7, 100.0, 140.0);
        MARKS.with(|m| assert!(m.borrow().fingers[0].moved));
        up(7);
        MARKS.with(|m| assert!(!m.borrow().tap));
    }
}
