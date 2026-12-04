//! `N9_STATS=1`: per-2s frame pacing summary in `$XDG_RUNTIME_DIR/n9-comp-stats.log`.

use std::{
    cell::RefCell,
    io::Write,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Acc {
    frames: u32,
    empty: u32,
    deferred: u32,
    commits: u32,
    touches: u32,
    render_us: u64,
    render_max_us: u64,
    vblank_max_us: u64,
    /// Сколько `queue_frame` попали в последние 2 мс перед ожидаемым vblank.
    late_queue: u32,
    dpms_skips: u32,
    last_vblank: Option<Instant>,
    start: Option<Instant>,
}

thread_local! {
    static ACC: RefCell<Option<Acc>> = RefCell::new(
        std::env::var_os("N9_STATS").map(|_| Acc::default())
    );
}

fn with(f: impl FnOnce(&mut Acc)) {
    ACC.with(|a| {
        if let Some(acc) = a.borrow_mut().as_mut() {
            f(acc);
            flush(acc);
        }
    });
}

pub fn frame(took: Duration) {
    with(|a| {
        let us = took.as_micros() as u64;
        a.frames += 1;
        a.render_us += us;
        a.render_max_us = a.render_max_us.max(us);
    });
}
pub fn empty() {
    with(|a| a.empty += 1);
}
pub fn deferred() {
    with(|a| a.deferred += 1);
}
pub fn commit() {
    with(|a| a.commits += 1);
}
pub fn touch() {
    with(|a| a.touches += 1);
}
/// Только настоящий DRM VBlank. Запасной таймер сюда не ходит — иначе
/// `vblank_gap_max` смешается с синтетическим тактом.
pub fn vblank() {
    with(|a| {
        let now = Instant::now();
        if let Some(prev) = a.last_vblank {
            let gap = now.duration_since(prev);
            // Пауза дольше 100 мс — простой, не дёрганье кадра.
            if gap < Duration::from_millis(100) {
                a.vblank_max_us = a.vblank_max_us.max(gap.as_micros() as u64);
            }
        }
        a.last_vblank = Some(now);
    });
}

pub fn late_queue() {
    with(|a| a.late_queue += 1);
}

// skip погашенного экрана не кадр.
pub fn dpms_skip() {
    with(|a| a.dpms_skips += 1);
}

pub(crate) fn format_line(
    unix_secs: u64,
    frames: u32,
    empty: u32,
    deferred: u32,
    commits: u32,
    touches: u32,
    avg: u64,
    max: u64,
    vblank_gap_max: u64,
    late_queue: u32,
) -> String {
    format!(
        "{:?} 2s: frames={} empty={} deferred={} commits={} touch={} render avg={}us max={}us vblank_gap_max={}us late_queue={}",
        unix_secs, frames, empty, deferred, commits, touches, avg, max, vblank_gap_max, late_queue
    )
}

fn window_is_quiet(
    frames: u32,
    commits: u32,
    touches: u32,
    late_queue: u32,
    vblank_max: u64,
    dpms_skips: u32,
) -> bool {
    let _ = dpms_skips;
    frames + commits + touches + late_queue == 0 && vblank_max == 0
}

fn flush(a: &mut Acc) {
    let start = *a.start.get_or_insert_with(Instant::now);
    if start.elapsed() < Duration::from_secs(2) {
        return;
    }
    if !window_is_quiet(a.frames, a.commits, a.touches, a.late_queue, a.vblank_max_us, a.dpms_skips) {
        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{dir}/n9-comp-stats.log"))
        {
            let avg = if a.frames > 0 { a.render_us / a.frames as u64 } else { 0 };
            let _ = writeln!(
                f,
                "{}",
                format_line(
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs(),
                    a.frames, a.empty, a.deferred, a.commits, a.touches, avg, a.render_max_us, a.vblank_max_us, a.late_queue,
                ),
            );
        }
    }
    *a = Acc { last_vblank: a.last_vblank, start: Some(Instant::now()), ..Acc::default() };
}

#[cfg(test)]
mod tests {
    use super::{format_line, window_is_quiet};

    #[test]
    fn format_line_matches_contract() {
        assert_eq!(
            format_line(10, 0, 1, 2, 3, 4, 5, 6, 7, 8),
            "10 2s: frames=0 empty=1 deferred=2 commits=3 touch=4 render avg=5us max=6us vblank_gap_max=7us late_queue=8",
        );
    }

    #[test]
    fn thousand_dpms_skips_stay_quiet_without_frames() {
        assert!(window_is_quiet(0, 0, 0, 0, 0, 1000));
        assert!(!window_is_quiet(1, 0, 0, 0, 0, 1000));
        assert!(!window_is_quiet(0, 1, 0, 0, 0, 1000));
        assert!(!window_is_quiet(0, 0, 1, 0, 0, 1000));
        assert!(!window_is_quiet(0, 0, 0, 1, 0, 1000));
        assert!(!window_is_quiet(0, 0, 0, 0, 1, 1000));
    }
}
