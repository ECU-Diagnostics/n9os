// Ползунки листа быстрых настроек: яркость и громкость (один рисунок, разные значения).
// Расчёт значения по касанию и выбор значка — чистые функции, с тестами.
use super::shade::{self, SL_X};
use super::{Act, Act2, Hit, Mode, Shell};
use crate::draw::*;

/// Ряд ползунка яркости (центр по y) и громкости под ним.
pub(super) const BRIGHT_Y: f32 = shade::SL_TOP;
pub(super) const VOLUME_Y: f32 = shade::SL_TOP + 52.0;

/// Доля 0..1 по x касания при ширине экрана `w`. Концы дорожки — SL_X от краёв.
pub(super) fn slider_frac(x: f32, w: f32) -> f32 {
    let bw = w - 2.0 * SL_X;
    if !x.is_finite() || !bw.is_finite() || bw <= 1.0 {
        return 0.0;
    }
    ((x - SL_X) / bw).clamp(0.0, 1.0)
}

/// Яркость не уходит в чёрный экран: нижний предел 2 %.
pub(super) fn bright_value(frac: f32) -> f32 {
    frac.max(0.02)
}

/// Громкость на ползунке: при отключённом звуке полоса пустая.
pub(super) fn volume_shown(volume: f32, muted: bool) -> f32 {
    if muted || !volume.is_finite() { 0.0 } else { volume.clamp(0.0, 1.0) }
}

/// Значок слева: при нуле процентов — «muted».
pub(super) fn volume_icon(shown: f32) -> &'static str {
    if (shown * 100.0).round() as i32 <= 0 { "audio-volume-muted" } else { "audio-volume-low" }
}

pub(super) fn draw_all(shell: &mut Shell, cv: &mut Cv, w: f32, dy: f32) {
    let vol = volume_shown(shell.st.volume, shell.st.muted);
    let b = shell.st.bright;
    draw_one(shell, cv, w, dy, BRIGHT_Y, b, ("brightness-low", "brightness-high"), Act::Bright, Act2::Bright);
    let vi = volume_icon(vol);
    draw_one(shell, cv, w, dy, VOLUME_Y, vol, (vi, "audio-volume-high"), Act::Volume, Act2::Volume);
}

#[allow(clippy::too_many_arguments)]
fn draw_one(shell: &mut Shell, cv: &mut Cv, w: f32, dy: f32, sy: f32, val: f32, icons: (&str, &str), hit: Act, kind: Act2) {
    let c = shade::pal(shell);
    let bw = w - 2.0 * SL_X;
    for (name, cx) in [(icons.0, 24.0), (icons.1, w - 24.0)] {
        if let Some(ip) = shell.r.icons.path(name) {
            cv.app_icon_c(&ip, cx, sy, 20.0, 1.0);
        }
    }
    cv.pill(SL_X, sy - 2.0, bw, 4.0, c.border, 1.0);
    let fw = (bw * val).clamp(0.0, bw);
    cv.pill(SL_X, sy - 2.0, fw.max(4.0), 4.0, c.accent, 1.0);
    cv.circle(SL_X + fw, sy, 12.0, c.border, 1.0);
    cv.circle(SL_X + fw, sy, 11.0, c.tile, 1.0);
    shell.hits_shade.push(Hit { x: 16.0, y: sy - 22.0 + dy, w: w - 32.0, h: 44.0, act: hit });
    // Процент над ползунком, пока его тянут.
    if matches!(shell.touch.as_ref().map(|t| t.mode), Some(Mode::Slider(k)) if k == kind) {
        let t = format!("{}%", (val * 100.0).round() as i32);
        cv.txt_c(&mut shell.r.fonts.med, SL_X + fw, sy - 26.0, 13.0, &t, c.text, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frac_maps_track_ends() {
        let w = 393.0;
        assert_eq!(slider_frac(0.0, w), 0.0);
        assert_eq!(slider_frac(w, w), 1.0);
        assert!((slider_frac(w / 2.0, w) - 0.5).abs() < 1e-6);
        assert_eq!(slider_frac(f32::NAN, w), 0.0);
    }

    #[test]
    fn bright_has_floor() {
        assert_eq!(bright_value(0.0), 0.02);
        assert_eq!(bright_value(0.7), 0.7);
    }

    #[test]
    fn muted_volume_shows_empty_and_muted_icon() {
        assert_eq!(volume_shown(0.6, true), 0.0);
        assert_eq!(volume_shown(0.6, false), 0.6);
        assert_eq!(volume_shown(7.0, false), 1.0);
        assert_eq!(volume_icon(0.0), "audio-volume-muted");
        assert_eq!(volume_icon(0.004), "audio-volume-muted");
        assert_eq!(volume_icon(0.3), "audio-volume-low");
    }

    #[test]
    fn rows_do_not_overlap_and_fit() {
        assert!(VOLUME_Y - BRIGHT_Y >= 48.0);
        assert!(VOLUME_Y + 22.0 < 851.0 - 30.0);
        assert!(BRIGHT_Y > shade::QS_TILES + 5.0 * shade::QS_PITCH);
    }

    #[test]
    fn slider_drag_updates_volume_and_emits() {
        use std::time::Instant;
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        s.st.muted = true;
        s.st.volume = 0.1;
        s.slide(Act2::Volume, s.screen.0 / 2.0, Instant::now(), true);
        assert!((s.st.volume - 0.5).abs() < 0.01);
        assert!(!s.st.muted);
        assert!(s.take_actions().iter().any(|a| matches!(a, super::super::Action::SetVolume(v) if (*v - 0.5).abs() < 0.01)));
    }
}
