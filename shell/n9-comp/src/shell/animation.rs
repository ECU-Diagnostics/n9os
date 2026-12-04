//! 200 ms ease-out cubic open / minimize. One 16 ms timer while anything runs.

use std::time::{Duration, Instant};

use smithay::{
    reexports::calloop::timer::{TimeoutAction, Timer},
    utils::IsAlive,
};

use crate::state::N9State;

use super::focus;

pub(super) const ANIM_DURATION: Duration = Duration::from_millis(200);
const ANIM_FRAME: Duration = Duration::from_millis(16);
/// Opening scale at t = 0. Minimize ends at the same scale.
const OPEN_SCALE_FROM: f64 = 0.92;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnimKind {
    Open,
    Minimize,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Anim {
    pub kind: AnimKind,
    pub started: Instant,
}

impl Anim {
    pub(super) fn open(now: Instant) -> Self {
        Self {
            kind: AnimKind::Open,
            started: now,
        }
    }

    pub(super) fn minimize(now: Instant) -> Self {
        Self {
            kind: AnimKind::Minimize,
            started: now,
        }
    }

    /// The opposite animation, started so its pose at `now` matches this one.
    pub(super) fn reversed(self, now: Instant) -> Self {
        let done = now.saturating_duration_since(self.started).min(ANIM_DURATION);
        let left = ANIM_DURATION - done;
        let started = now.checked_sub(left).unwrap_or(now);
        let kind = match self.kind {
            AnimKind::Open => AnimKind::Minimize,
            AnimKind::Minimize => AnimKind::Open,
        };
        Self { kind, started }
    }
}

/// Ease-out cubic: `1 - (1 - t)^3`. Monotonic on `[0, 1]`.
fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let u = 1.0 - t;
    1.0 - u * u * u
}

/// `N9_ANIM_AT_MS`, if it is a non-negative integer. Empty or garbage is ignored.
fn parse_freeze_ms(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        text.parse().ok()
    }
}

/// Headless shots sample `started + N9_ANIM_AT_MS` instead of the wall clock.
fn freeze_ms() -> Option<u64> {
    let raw = std::env::var_os("N9_ANIM_AT_MS")?;
    parse_freeze_ms(raw.to_str()?)
}

fn elapsed_for(anim: Anim, now: Instant) -> Duration {
    match freeze_ms() {
        Some(ms) => Duration::from_millis(ms),
        None => now.saturating_duration_since(anim.started),
    }
}

/// `(extra_scale, alpha, finished)`.
///
/// Milliseconds are truncated, so 0 / 100 / 200 land on t = 0, 0.5, 1.
/// The t = 1 sample is the same curve as every earlier frame, not a snap.
pub(super) fn sample(anim: Anim, now: Instant) -> (f64, f32, bool) {
    sample_elapsed(anim.kind, elapsed_for(anim, now))
}

fn sample_elapsed(kind: AnimKind, elapsed: Duration) -> (f64, f32, bool) {
    let ms = elapsed.as_millis();
    let limit = ANIM_DURATION.as_millis();
    let done = ms >= limit;
    let t = if done {
        1.0
    } else {
        (ms as f64) / (limit as f64)
    };
    let eased = ease_out_cubic(t);
    let (scale, alpha) = match kind {
        AnimKind::Open => (
            OPEN_SCALE_FROM + (1.0 - OPEN_SCALE_FROM) * eased,
            eased as f32,
        ),
        AnimKind::Minimize => (
            1.0 - (1.0 - OPEN_SCALE_FROM) * eased,
            (1.0 - eased) as f32,
        ),
    };
    (scale, alpha.clamp(0.0, 1.0), done)
}

/// What a sampled animation contributes to the draw list.
///
/// Minimize at t = 1 is absent. Open at t = 1 stays on the curve (scale 1, alpha 1).
fn pose(kind: AnimKind, scale: f64, alpha: f32, done: bool) -> Option<(f64, f32)> {
    if done && kind == AnimKind::Minimize {
        None
    } else {
        Some((scale, alpha))
    }
}

pub(super) fn any_running(state: &N9State) -> bool {
    state.shell.windows.iter().any(|win| win.anim.is_some()) || state.shell.overview.animating()
}

/// Scale and alpha for a window that should be drawn, or `None` if it stays off the list.
pub(super) fn presentation(win: &super::ShellWindow, now: Instant) -> Option<(f64, f32)> {
    if !win.mapped || win.hidden || !win.window.alive() {
        return None;
    }
    let Some(anim) = win.anim else {
        return Some((1.0, 1.0));
    };
    let (scale, alpha, done) = sample(anim, now);
    pose(anim.kind, scale, alpha, done)
}

pub fn tick_animations(state: &mut N9State, now: Instant) -> bool {
    let mut changed = false;
    // A headless shot freezes the clock. Completing here would hide a minimize
    // (or drop an open) before `--after-ms`, using the wall clock instead of
    // `N9_ANIM_AT_MS`.
    if freeze_ms().is_none() {
        for win in &mut state.shell.windows {
            let Some(anim) = win.anim else {
                continue;
            };
            let (_, _, done) = sample(anim, now);
            if !done {
                continue;
            }
            changed = true;
            win.anim = None;
            if anim.kind == AnimKind::Minimize {
                win.hidden = true;
            }
        }
    }

    let dead: Vec<u64> = state
        .shell
        .windows
        .iter()
        .filter(|win| !win.window.alive())
        .map(|win| win.id)
        .collect();
    state.shell.windows.retain(|win| win.window.alive());
    let removed = !dead.is_empty();
    if removed {
        changed = true;
    }
    for id in dead {
        super::recents::window_gone(state, id);
    }
    if super::recents::tick(state, now) {
        changed = true;
    }

    let running = any_running(state);
    // The firing callback drops itself via TimeoutAction::Drop. Removing the
    // running source from inside calloop is not allowed.
    if !running && !state.shell.anim_timer_firing {
        if let Some(token) = state.shell.anim_token.take() {
            state.loop_handle.remove(token);
        }
    }

    if removed {
        focus::focus_top(state);
    }
    if changed || running {
        state.needs_redraw = true;
    }
    running
}

pub(super) fn sync_timer(state: &mut N9State) {
    if any_running(state) {
        arm_timer(state);
    } else if !state.shell.anim_timer_firing {
        if let Some(token) = state.shell.anim_token.take() {
            state.loop_handle.remove(token);
        }
    }
}

fn arm_timer(state: &mut N9State) {
    if state.shell.anim_token.is_some() {
        return;
    }
    match state.loop_handle.insert_source(
        Timer::from_duration(ANIM_FRAME),
        |_deadline, _metadata, state: &mut N9State| {
            state.shell.anim_timer_firing = true;
            let still = tick_animations(state, Instant::now());
            state.shell.anim_timer_firing = false;
            state.needs_redraw = true;
            if still {
                TimeoutAction::ToDuration(ANIM_FRAME)
            } else {
                state.shell.anim_token = None;
                TimeoutAction::Drop
            }
        },
    ) {
        Ok(token) => state.shell.anim_token = Some(token),
        Err(err) => tracing::warn!("animation timer not armed: {err:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-6;

    fn near(got: f64, expect: f64) {
        assert!((got - expect).abs() < EPS, "{got} != {expect}");
    }

    fn at(kind: AnimKind, ms: u64) -> (f64, f32, bool) {
        sample_elapsed(kind, Duration::from_millis(ms))
    }

    fn assert_keyframes(sample_at: impl Fn(AnimKind, u64) -> (f64, f32, bool)) {
        let (scale, alpha, done) = sample_at(AnimKind::Open, 0);
        assert!(!done);
        near(scale, 0.92);
        near(f64::from(alpha), 0.0);

        let (scale, alpha, done) = sample_at(AnimKind::Open, 100);
        assert!(!done);
        let eased = 0.875;
        near(f64::from(alpha), eased);
        near(scale, 0.92 + 0.08 * eased);
        near(scale, 0.99);

        let (scale, alpha, done) = sample_at(AnimKind::Open, 200);
        assert!(done);
        near(scale, 1.0);
        near(f64::from(alpha), 1.0);

        let (scale, alpha, done) = sample_at(AnimKind::Minimize, 0);
        assert!(!done);
        near(scale, 1.0);
        near(f64::from(alpha), 1.0);

        let (scale, alpha, done) = sample_at(AnimKind::Minimize, 100);
        assert!(!done);
        near(scale, 1.0 - 0.08 * eased);
        near(scale, 0.93);
        near(f64::from(alpha), 1.0 - eased);
        near(f64::from(alpha), 0.125);

        let (scale, alpha, done) = sample_at(AnimKind::Minimize, 200);
        assert!(done);
        near(scale, 0.92);
        near(f64::from(alpha), 0.0);
        assert!(pose(AnimKind::Minimize, scale, alpha, done).is_none());
        assert!(pose(AnimKind::Open, 1.0, 1.0, true).is_some());
    }

    #[test]
    fn sample_open_and_minimize_keyframes() {
        assert_keyframes(at);
        if std::env::var_os("N9_ANIM_AT_MS").is_some() {
            return;
        }
        let started = Instant::now();
        assert_keyframes(|kind, ms| {
            let anim = match kind {
                AnimKind::Open => Anim::open(started),
                AnimKind::Minimize => Anim::minimize(started),
            };
            sample(anim, started + Duration::from_millis(ms))
        });
    }

    #[test]
    fn ease_out_cubic_midpoint_and_ends() {
        near(ease_out_cubic(0.0), 0.0);
        near(ease_out_cubic(0.5), 0.875);
        near(ease_out_cubic(1.0), 1.0);
    }

    #[test]
    fn open_and_minimize_are_monotonic_without_a_last_frame_jump() {
        for kind in [AnimKind::Open, AnimKind::Minimize] {
            let open = kind == AnimKind::Open;
            let mut prev = at(kind, 0);
            assert!(!prev.2);
            for ms in 1..=200 {
                let cur = at(kind, ms);
                let d_scale = cur.0 - prev.0;
                let d_alpha = f64::from(cur.1) - f64::from(prev.1);
                if open {
                    assert!(d_scale >= -EPS, "open scale backwards at {ms}");
                    assert!(d_alpha >= -EPS, "open alpha backwards at {ms}");
                } else {
                    assert!(d_scale <= EPS, "minimize scale forwards at {ms}");
                    assert!(d_alpha <= EPS, "minimize alpha forwards at {ms}");
                }
                // Largest ease-out step is the first millisecond (~0.015 of alpha).
                assert!(d_scale.abs() < 0.01, "scale jump {d_scale} at {ms}");
                assert!(d_alpha.abs() < 0.02, "alpha jump {d_alpha} at {ms}");
                if ms == 200 {
                    assert!(cur.2);
                    assert!(d_scale.abs() < 1e-3, "last scale step {d_scale}");
                    assert!(d_alpha.abs() < 1e-3, "last alpha step {d_alpha}");
                } else {
                    assert!(!cur.2);
                }
                prev = cur;
            }
        }
    }

    #[test]
    fn open_done_matches_the_curve_not_a_snap() {
        let (before_s, before_a, before_done) = at(AnimKind::Open, 199);
        let (scale, alpha, done) = at(AnimKind::Open, 200);
        assert!(!before_done && done);
        let shown = pose(AnimKind::Open, scale, alpha, done).unwrap();
        near(shown.0, scale);
        near(f64::from(shown.1), f64::from(alpha));
        assert!(shown.0 >= before_s);
        assert!(shown.0 - before_s < 1e-3);
        assert!(f64::from(shown.1) - f64::from(before_a) < 1e-3);
    }

    #[test]
    fn parse_freeze_ms_accepts_shot_times_only() {
        assert_eq!(parse_freeze_ms("0"), Some(0));
        assert_eq!(parse_freeze_ms("100"), Some(100));
        assert_eq!(parse_freeze_ms(" 200 "), Some(200));
        assert_eq!(parse_freeze_ms(""), None);
        assert_eq!(parse_freeze_ms("nope"), None);
        assert_eq!(parse_freeze_ms("-1"), None);
    }
}
