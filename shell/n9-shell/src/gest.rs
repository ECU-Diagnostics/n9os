// Полоска жестов внизу: назад (горизонтально), домой, недавние.
use crate::draw::{Rgb, WHITE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    None,
    Back,
    Home,
    Recents,
    CloseRecents,
}

// Единственное место констант полосы жестов ОБОЛОЧКИ (запасной путь, когда компоновщик не перехватил жест).
// Копия в n9-comp (input/events.rs) живёт отдельно и в этом крейте не трогается; вторых копий в n9-shell нет.
const BACK_DX: f32 = 48.0;
const HOME_DY: f32 = 40.0;
const RECENTS_DY: f32 = 110.0;
const RECENTS_PAUSE_MS: u128 = 180;
const RECENTS_MAX_VY: f32 = -400.0;

/// Жест отпущен на полоске. Вертикаль «вверх и удержать» — недавние, короткий свайп вверх — домой,
/// горизонтальный — назад.
pub fn end_gesture(app_open: bool, recents: f32, dx: f32, dy: f32, vy: f32, still_ms: u128, has_tops: bool) -> End {
    if dx.abs() > BACK_DX && dx.abs() > dy.abs() * 1.15 {
        if recents > 0.5 {
            return End::CloseRecents;
        }
        if app_open {
            return End::Back;
        }
        return End::None;
    }
    if recents > 0.5 && dy < -30.0 {
        return End::CloseRecents;
    }
    if app_open && dy < -HOME_DY {
        let paused = still_ms > RECENTS_PAUSE_MS;
        if has_tops && dy < -RECENTS_DY && paused && vy > RECENTS_MAX_VY {
            return End::Recents;
        }
        return End::Home;
    }
    End::None
}

pub fn draw(cv: &mut crate::draw::Cv, hot: bool) {
    let w = cv.w();
    let bh = if hot { 5.0 } else { 4.0 };
    let bw = if hot { 124.0 } else { 108.0 };
    let y = (super::GEST_H - bh) / 2.0;
    let x = w / 2.0 - bw / 2.0;
    cv.pill(x - 0.6, y, bw + 1.2, bh, WHITE, 0.7);
    let ink: Rgb = [0x23, 0x26, 0x29];
    cv.pill(x, y, bw, bh, ink, if hot { 0.82 } else { 0.5 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_recents_back() {
        assert_eq!(end_gesture(true, 0.0, 0.0, -60.0, -800.0, 20, true), End::Home);
        assert_eq!(end_gesture(true, 0.0, 2.0, -160.0, -50.0, 220, true), End::Recents);
        assert_eq!(end_gesture(true, 0.0, 80.0, -10.0, 0.0, 30, true), End::Back);
        assert_eq!(end_gesture(false, 0.0, 4.0, -6.0, 0.0, 10, false), End::None);
        assert_eq!(end_gesture(false, 0.0, 0.0, -40.0, -100.0, 20, false), End::None, "на столе свайп вверх ничего не открывает");
        assert_eq!(end_gesture(false, 1.0, 0.0, -40.0, -100.0, 20, true), End::CloseRecents);
    }
}
