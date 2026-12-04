//! Скриптовое касание для стенда headless (`N9_TOUCH_SCRIPT`).
//!
//! Идёт тем же путём, что libinput (`touch_*_at`): жест Android, фокус,
//! popup-grab — всё настоящее. Нужен только чтобы проверять жесты поверх
//! реальных клиентов без пальца.
//!
//! Формат: операции через `;`, каждая `<мс>:<действие>`, мс от старта скрипта.
//! * `d<слот>,<x>,<y>` — палец вниз; `m<слот>,<x>,<y>` — сдвиг; `u<слот>` — вверх.
//! * `f` — `wl_touch.frame` (после каждой операции он ставится сам).
//!
//! Координаты — логические dp выхода. Старт скрипта —
//! `N9_TOUCH_SCRIPT_AFTER_MS` (по умолчанию 1500) после запуска композитора.
//!
//! Пример: Назад от левого края — `0:d0,2,400;40:m0,30,400;80:m0,80,400;120:u0`.

use std::time::Duration;

use smithay::{
    backend::input::{InputTime, TouchSlot},
    reexports::calloop::{
        timer::{TimeoutAction, Timer},
        LoopHandle,
    },
    utils::Point,
};

use super::events::{touch_down_at, touch_frame, touch_motion_at, touch_up_at};
use crate::state::N9State;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Act {
    Down(u32, f64, f64),
    Move(u32, f64, f64),
    Up(u32),
    Frame,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Op {
    pub at_ms: u64,
    pub act: Act,
}

pub(crate) fn parse(script: &str) -> Result<Vec<Op>, String> {
    let mut ops = Vec::new();
    for raw in script.split(';') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let (at, act) = raw
            .split_once(':')
            .ok_or_else(|| format!("нет ':' в «{raw}»"))?;
        let at_ms: u64 = at.trim().parse().map_err(|_| format!("время «{at}»"))?;
        let act = act.trim();
        let (head, rest) = act.split_at(act.chars().next().map_or(0, char::len_utf8));
        let nums = |n: usize| -> Result<Vec<f64>, String> {
            let parts: Vec<&str> = rest.split(',').map(str::trim).collect();
            if parts.len() != n {
                return Err(format!("«{raw}»: нужно {n} числа"));
            }
            parts
                .iter()
                .map(|p| p.parse::<f64>().map_err(|_| format!("«{raw}»: число «{p}»")))
                .collect()
        };
        let act = match head {
            "d" | "m" => {
                let v = nums(3)?;
                let slot = v[0] as u32;
                if head == "d" {
                    Act::Down(slot, v[1], v[2])
                } else {
                    Act::Move(slot, v[1], v[2])
                }
            }
            "u" => Act::Up(nums(1)?[0] as u32),
            "f" => Act::Frame,
            _ => return Err(format!("действие «{act}»")),
        };
        ops.push(Op { at_ms, act });
    }
    ops.sort_by_key(|op| op.at_ms);
    Ok(ops)
}

/// Заводит таймеры. Ошибку разбора только логирует: стенд не должен падать.
pub fn install(handle: &LoopHandle<'static, N9State>, script: &str, after_ms: u64) {
    let ops = match parse(script) {
        Ok(ops) => ops,
        Err(err) => {
            tracing::error!("N9_TOUCH_SCRIPT: {err}");
            return;
        }
    };
    tracing::info!(ops = ops.len(), after_ms, "touch script armed");
    for op in ops {
        let timer = Timer::from_duration(Duration::from_millis(after_ms + op.at_ms));
        let at_ms = op.at_ms;
        let res = handle.insert_source(timer, move |_, _, state| {
            run(state, op.act, at_ms);
            TimeoutAction::Drop
        });
        if let Err(err) = res {
            tracing::error!("touch script timer: {err:?}");
        }
    }
}

fn run(state: &mut N9State, act: Act, at_ms: u64) {
    // Время событий — монотонные мс из скрипта плюс база: жест меряет паузы по разности.
    let time = InputTime::from_millis(100_000 + at_ms as u32);
    let slot = |s: u32| TouchSlot::from(Some(s));
    match act {
        Act::Down(s, x, y) => {
            touch_down_at(state, slot(s), Point::from((x, y)), time);
            touch_frame(state);
        }
        Act::Move(s, x, y) => {
            touch_motion_at(state, slot(s), Point::from((x, y)), time);
            touch_frame(state);
        }
        Act::Up(s) => {
            touch_up_at(state, slot(s), time);
            touch_frame(state);
        }
        Act::Frame => touch_frame(state),
    }
    state.needs_redraw = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_back_swipe() {
        let ops = parse("0:d0,2,400;40:m0,30,400; 120:u0").unwrap();
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0], Op { at_ms: 0, act: Act::Down(0, 2.0, 400.0) });
        assert_eq!(ops[1].act, Act::Move(0, 30.0, 400.0));
        assert_eq!(ops[2].act, Act::Up(0));
    }

    #[test]
    fn sorts_by_time_and_skips_empty() {
        let ops = parse("50:u0;;10:d1,1.5,2.5;").unwrap();
        assert_eq!(ops[0].act, Act::Down(1, 1.5, 2.5));
        assert_eq!(ops[1].act, Act::Up(0));
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("x").is_err());
        assert!(parse("0:z1").is_err());
        assert!(parse("0:d0,1").is_err());
        assert!(parse("a:u0").is_err());
    }
}
