// Касание, мышь и щипок стола. Клавиатуру не разбирает.
// Долгое нажатие — 450 мс (контекстное меню, то же, что ПКМ). Порог сдвига — 8 dp.
// Ключ жеста берётся в Down. Щипок: px = clamp_icon(base * dist / dist0), предел 16..=256.

use super::desk_types::clamp_icon;

const SLOP_DP: f32 = 8.0;
const LONG_MS: u64 = 450;
/// Один щелчок: ×1.1 или ÷1.1 по знаку dy, не по модулю.
const WHEEL_ZOOM: f32 = 1.1;

#[derive(Clone, Debug, PartialEq)]
pub enum Evt {
    Tap {
        key: String,
    },
    Long {
        key: String,
        x: f32,
        y: f32,
    },
    Right {
        key: String,
        x: f32,
        y: f32,
    },
    Empty {
        x: f32,
        y: f32,
        right: bool,
    },
    Drag {
        key: String,
        x: f32,
        y: f32,
        up: bool,
    },
    Pinch {
        px: f32,
    },
    Scroll {
        dy: f32,
    },
    ZoomWheel {
        px: f32,
    },
    SelectAdd {
        key: String,
    },
    Hover {
        key: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ptr {
    Down,
    Move,
    Up,
    RightDown,
    Wheel { ctrl: bool, dy: f32 },
    SecondDown,
    SecondMove,
    SecondUp,
    Cancel,
}

#[derive(Clone, Debug)]
enum Back {
    /// После щипка click (Tap / SelectAdd / Empty) не шлём.
    Mute,
    Drag {
        key: String,
    },
    Scroll {
        y0: f32,
    },
}

#[derive(Clone, Debug)]
enum Phase {
    Idle,
    /// Палец вниз, жест ещё не выбран.
    Track {
        key: String,
        x0: f32,
        y0: f32,
        x: f32,
        y: f32,
        t0: u64,
        long: bool,
    },
    Drag {
        key: String,
        x: f32,
        y: f32,
    },
    /// Прокрутка пустого места. `dy` на Move — от y0 (точка Down), не приращение.
    Scroll {
        x: f32,
        y: f32,
        y0: f32,
    },
    Pinch {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        dist0: f32,
        base: f32,
        back: Back,
    },
    /// Первый палец ещё вниз, но жест съеден щипком.
    Held {
        x: f32,
        y: f32,
    },
}

pub struct In {
    icon: f32,
    select: bool,
    hover: String,
    phase: Phase,
}

impl In {
    pub fn new(icon_px: f32) -> Self {
        Self {
            icon: clamp_icon(icon_px),
            select: false,
            hover: String::new(),
            phase: Phase::Idle,
        }
    }

    pub fn set_select(&mut self, on: bool) {
        self.select = on;
    }

    pub fn select_on(&self) -> bool {
        self.select
    }

    pub fn icon_px(&self) -> f32 {
        self.icon
    }

    /// Абсолютный кегль после смены вида. Щипок дальше считает от него.
    pub fn set_icon(&mut self, px: f32) {
        self.icon = clamp_icon(px);
    }

    /// hit — ключ под курсором, пустая строка = пустое место.
    /// t_ms монотонные миллисекунды вызывающего.
    pub fn pointer(&mut self, kind: Ptr, x: f32, y: f32, t_ms: u64, hit: &str) -> Vec<Evt> {
        match kind {
            Ptr::Down => self.down(x, y, t_ms, hit),
            Ptr::Move => self.motion(x, y, t_ms, hit),
            Ptr::Up => self.up(x, y, t_ms),
            Ptr::RightDown => right(x, y, hit),
            Ptr::Wheel { ctrl, dy } => self.wheel(ctrl, dy),
            Ptr::SecondDown => self.second_down(x, y),
            Ptr::SecondMove => self.second_move(x, y),
            Ptr::SecondUp => self.second_up(),
            Ptr::Cancel => self.cancel(),
        }
    }

    /// Вызвать из кадра, чтобы долгое нажатие сработало без нового движения.
    pub fn tick(&mut self, t_ms: u64) -> Vec<Evt> {
        match &mut self.phase {
            Phase::Track {
                key,
                x,
                y,
                t0,
                long,
                ..
            } if !*long && t_ms.saturating_sub(*t0) >= LONG_MS => {
                *long = true;
                vec![Evt::Long {
                    key: key.clone(),
                    x: *x,
                    y: *y,
                }]
            }
            _ => Vec::new(),
        }
    }

    fn down(&mut self, x: f32, y: f32, t_ms: u64, hit: &str) -> Vec<Evt> {
        self.phase = Phase::Track {
            key: hit.to_string(),
            x0: x,
            y0: y,
            x,
            y,
            t0: t_ms,
            long: false,
        };
        Vec::new()
    }

    fn motion(&mut self, x: f32, y: f32, t_ms: u64, hit: &str) -> Vec<Evt> {
        if matches!(self.phase, Phase::Idle) {
            return self.hover(hit);
        }
        if let Some(px) = self.pinch_to(false, x, y) {
            self.icon = px;
            return vec![Evt::Pinch { px }];
        }
        if matches!(self.phase, Phase::Track { .. }) {
            return self.on_track_move(x, y, t_ms);
        }
        match &mut self.phase {
            Phase::Held { x: px, y: py } => {
                *px = x;
                *py = y;
                Vec::new()
            }
            Phase::Drag { key, x: px, y: py } => {
                *px = x;
                *py = y;
                vec![Evt::Drag {
                    key: key.clone(),
                    x,
                    y,
                    up: false,
                }]
            }
            Phase::Scroll { x: px, y: py, y0 } => {
                *px = x;
                *py = y;
                let y0 = *y0;
                vec![Evt::Scroll { dy: y - y0 }]
            }
            Phase::Idle | Phase::Track { .. } | Phase::Pinch { .. } => Vec::new(),
        }
    }

    fn on_track_move(&mut self, x: f32, y: f32, t_ms: u64) -> Vec<Evt> {
        enum Step {
            None,
            Long(String),
            Drag(String),
            Scroll(f32),
        }
        let step = {
            let Phase::Track {
                key,
                x0,
                y0,
                x: px,
                y: py,
                t0,
                long,
            } = &mut self.phase
            else {
                return Vec::new();
            };
            *px = x;
            *py = y;
            let travelled = hypot(*x0, *y0, x, y);
            if *long || travelled > SLOP_DP {
                // Пустое место до лонга — прокрутка. После лонга даже пустой ключ тащим.
                if *long || !key.is_empty() {
                    Step::Drag(key.clone())
                } else {
                    Step::Scroll(*y0)
                }
            } else if !*long && t_ms.saturating_sub(*t0) >= LONG_MS {
                *long = true;
                Step::Long(key.clone())
            } else {
                Step::None
            }
        };
        match step {
            Step::None => Vec::new(),
            Step::Long(key) => vec![Evt::Long { key, x, y }],
            Step::Drag(key) => {
                self.phase = Phase::Drag {
                    key: key.clone(),
                    x,
                    y,
                };
                vec![Evt::Drag {
                    key,
                    x,
                    y,
                    up: false,
                }]
            }
            Step::Scroll(y0) => {
                self.phase = Phase::Scroll { x, y, y0 };
                vec![Evt::Scroll { dy: y - y0 }]
            }
        }
    }

    fn up(&mut self, x: f32, y: f32, t_ms: u64) -> Vec<Evt> {
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Idle | Phase::Held { .. } | Phase::Scroll { .. } => Vec::new(),
            Phase::Drag { key, .. } => vec![Evt::Drag {
                key,
                x,
                y,
                up: true,
            }],
            Phase::Pinch { back, .. } => match back {
                Back::Drag { key } => vec![Evt::Drag {
                    key,
                    x,
                    y,
                    up: true,
                }],
                Back::Mute | Back::Scroll { .. } => Vec::new(),
            },
            Phase::Track {
                key,
                x0,
                y0,
                t0,
                long,
                ..
            } => {
                if long {
                    vec![Evt::Drag {
                        key,
                        x,
                        y,
                        up: true,
                    }]
                } else if hypot(x0, y0, x, y) > SLOP_DP {
                    if key.is_empty() {
                        vec![Evt::Scroll { dy: y - y0 }]
                    } else {
                        vec![Evt::Drag {
                            key,
                            x,
                            y,
                            up: true,
                        }]
                    }
                } else if t_ms.saturating_sub(t0) >= LONG_MS {
                    vec![
                        Evt::Long {
                            key: key.clone(),
                            x,
                            y,
                        },
                        Evt::Drag {
                            key,
                            x,
                            y,
                            up: true,
                        },
                    ]
                } else if key.is_empty() {
                    vec![Evt::Empty { x, y, right: false }]
                } else if self.select {
                    vec![Evt::SelectAdd { key }]
                } else {
                    vec![Evt::Tap { key }]
                }
            }
        }
    }

    fn second_down(&mut self, x: f32, y: f32) -> Vec<Evt> {
        let Some((x1, y1, back)) = self.pinch_anchor() else {
            return Vec::new();
        };
        self.start_pinch(x1, y1, x, y, back)
    }

    fn pinch_anchor(&self) -> Option<(f32, f32, Back)> {
        match &self.phase {
            Phase::Track {
                x, y, key, long, ..
            } => {
                let back = if *long {
                    Back::Drag { key: key.clone() }
                } else {
                    Back::Mute
                };
                Some((*x, *y, back))
            }
            Phase::Drag { x, y, key } => Some((*x, *y, Back::Drag { key: key.clone() })),
            Phase::Scroll { x, y, y0 } => Some((*x, *y, Back::Scroll { y0: *y0 })),
            Phase::Held { x, y } => Some((*x, *y, Back::Mute)),
            Phase::Pinch { x1, y1, back, .. } => Some((*x1, *y1, back.clone())),
            Phase::Idle => None,
        }
    }

    fn start_pinch(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, back: Back) -> Vec<Evt> {
        let dist0 = hypot(x1, y1, x2, y2);
        let base = self.icon;
        let px = scale(base, dist0, dist0);
        self.icon = px;
        self.phase = Phase::Pinch {
            x1,
            y1,
            x2,
            y2,
            dist0,
            base,
            back,
        };
        vec![Evt::Pinch { px }]
    }

    fn second_move(&mut self, x: f32, y: f32) -> Vec<Evt> {
        let Some(px) = self.pinch_to(true, x, y) else {
            return Vec::new();
        };
        self.icon = px;
        vec![Evt::Pinch { px }]
    }

    /// `second` — движется второй палец, иначе первый. None, если щипка нет.
    fn pinch_to(&mut self, second: bool, x: f32, y: f32) -> Option<f32> {
        let Phase::Pinch {
            x1,
            y1,
            x2,
            y2,
            dist0,
            base,
            ..
        } = &mut self.phase
        else {
            return None;
        };
        if second {
            *x2 = x;
            *y2 = y;
        } else {
            *x1 = x;
            *y1 = y;
        }
        Some(scale(*base, hypot(*x1, *y1, *x2, *y2), *dist0))
    }

    fn second_up(&mut self) -> Vec<Evt> {
        let next = match &self.phase {
            Phase::Pinch { x1, y1, back, .. } => Some(match back {
                Back::Mute => Phase::Held { x: *x1, y: *y1 },
                Back::Drag { key } => Phase::Drag {
                    key: key.clone(),
                    x: *x1,
                    y: *y1,
                },
                Back::Scroll { y0 } => Phase::Scroll {
                    x: *x1,
                    y: *y1,
                    y0: *y0,
                },
            }),
            _ => None,
        };
        if let Some(next) = next {
            self.phase = next;
        }
        Vec::new()
    }

    fn wheel(&mut self, ctrl: bool, dy: f32) -> Vec<Evt> {
        if !ctrl {
            return vec![Evt::Scroll { dy }];
        }
        if dy > 0.0 {
            self.icon = clamp_icon(self.icon * WHEEL_ZOOM);
        } else if dy < 0.0 {
            self.icon = clamp_icon(self.icon / WHEEL_ZOOM);
        }
        vec![Evt::ZoomWheel { px: self.icon }]
    }

    fn hover(&mut self, hit: &str) -> Vec<Evt> {
        if self.hover == hit {
            return Vec::new();
        }
        self.hover = hit.to_string();
        vec![Evt::Hover {
            key: self.hover.clone(),
        }]
    }

    fn cancel(&mut self) -> Vec<Evt> {
        self.phase = Phase::Idle;
        Vec::new()
    }
}

fn right(x: f32, y: f32, hit: &str) -> Vec<Evt> {
    if hit.is_empty() {
        vec![Evt::Empty { x, y, right: true }]
    } else {
        vec![Evt::Right {
            key: hit.to_string(),
            x,
            y,
        }]
    }
}

fn hypot(x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    dx.hypot(dy)
}

/// Нулевая база не масштабирует (нет деления на ноль).
fn scale(base: f32, dist: f32, dist0: f32) -> f32 {
    let px = if dist0 > 1.0e-3 {
        base * dist / dist0
    } else {
        base
    };
    clamp_icon(px)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down_up(i: &mut In, key: &str, t1: u64) -> Vec<Evt> {
        let _ = i.pointer(Ptr::Down, 0.0, 0.0, 0, key);
        i.pointer(Ptr::Up, 0.0, 0.0, t1, key)
    }

    #[test]
    fn tap_on_key() {
        let mut i = In::new(48.0);
        assert!(i.pointer(Ptr::Down, 0.0, 0.0, 0, "a").is_empty());
        assert_eq!(
            i.pointer(Ptr::Up, 0.0, 0.0, 100, "a"),
            vec![Evt::Tap { key: "a".into() }]
        );
    }

    #[test]
    fn release_at_449_is_tap() {
        let mut i = In::new(48.0);
        assert_eq!(
            down_up(&mut i, "a", 449),
            vec![Evt::Tap { key: "a".into() }]
        );
    }

    #[test]
    fn two_taps_stay_separate() {
        let mut i = In::new(48.0);
        assert_eq!(down_up(&mut i, "a", 40), vec![Evt::Tap { key: "a".into() }]);
        assert_eq!(down_up(&mut i, "b", 80), vec![Evt::Tap { key: "b".into() }]);
    }

    #[test]
    fn long_once_at_450() {
        let mut i = In::new(48.0);
        assert!(i.pointer(Ptr::Down, 3.0, 4.0, 0, "a").is_empty());
        assert!(i.tick(449).is_empty());
        assert_eq!(
            i.tick(450),
            vec![Evt::Long {
                key: "a".into(),
                x: 3.0,
                y: 4.0
            }]
        );
        assert!(i.tick(451).is_empty());
        assert!(i.tick(900).is_empty());
    }

    #[test]
    fn long_release_ends_drag_not_tap() {
        let mut i = In::new(48.0);
        i.pointer(Ptr::Down, 4.0, 5.0, 0, "a");
        assert_eq!(
            i.tick(450),
            vec![Evt::Long {
                key: "a".into(),
                x: 4.0,
                y: 5.0
            }]
        );
        assert_eq!(
            i.pointer(Ptr::Up, 4.0, 5.0, 500, "a"),
            vec![Evt::Drag {
                key: "a".into(),
                x: 4.0,
                y: 5.0,
                up: true
            }]
        );
    }

    #[test]
    fn release_at_450_is_long_not_tap() {
        let mut i = In::new(48.0);
        i.pointer(Ptr::Down, 1.0, 2.0, 0, "a");
        assert_eq!(
            i.pointer(Ptr::Up, 1.0, 2.0, 450, "a"),
            vec![
                Evt::Long {
                    key: "a".into(),
                    x: 1.0,
                    y: 2.0
                },
                Evt::Drag {
                    key: "a".into(),
                    x: 1.0,
                    y: 2.0,
                    up: true
                },
            ]
        );
    }

    #[test]
    fn long_then_move_drags_same_key() {
        let mut i = In::new(48.0);
        i.pointer(Ptr::Down, 1.0, 1.0, 0, "a");
        assert!(matches!(i.tick(450).as_slice(), [Evt::Long { .. }]));
        // Меньше 8 dp, но лонг уже был — это перенос, ключ не с курсора.
        assert_eq!(
            i.pointer(Ptr::Move, 2.0, 1.0, 500, "b"),
            vec![Evt::Drag {
                key: "a".into(),
                x: 2.0,
                y: 1.0,
                up: false
            }]
        );
        assert_eq!(
            i.pointer(Ptr::Up, 2.0, 1.0, 560, "b"),
            vec![Evt::Drag {
                key: "a".into(),
                x: 2.0,
                y: 1.0,
                up: true
            }]
        );
    }

    #[test]
    fn slide_before_long_is_drag() {
        let mut i = In::new(48.0);
        i.pointer(Ptr::Down, 0.0, 0.0, 0, "a");
        assert_eq!(
            i.pointer(Ptr::Move, 20.0, 0.0, 200, "a"),
            vec![Evt::Drag {
                key: "a".into(),
                x: 20.0,
                y: 0.0,
                up: false
            }]
        );
        assert!(i.tick(450).is_empty());
        assert_eq!(
            i.pointer(Ptr::Up, 22.0, 1.0, 300, "z"),
            vec![Evt::Drag {
                key: "a".into(),
                x: 22.0,
                y: 1.0,
                up: true
            }]
        );
        assert_eq!(i.icon_px(), 48.0);
    }

    #[test]
    fn slop_edge_and_diagonal() {
        let mut i = In::new(48.0);
        i.pointer(Ptr::Down, 0.0, 0.0, 0, "a");
        assert!(i.pointer(Ptr::Move, 8.0, 0.0, 40, "a").is_empty());
        assert_eq!(
            i.pointer(Ptr::Up, 8.0, 0.0, 80, "a"),
            vec![Evt::Tap { key: "a".into() }]
        );
        i.pointer(Ptr::Down, 0.0, 0.0, 100, "a");
        assert!(matches!(
            i.pointer(Ptr::Move, 6.0, 6.0, 140, "a").as_slice(),
            [Evt::Drag { up: false, .. }]
        ));
    }

    #[test]
    fn right_down_is_immediate() {
        let mut i = In::new(48.0);
        assert_eq!(
            i.pointer(Ptr::RightDown, 9.0, 8.0, 0, "a"),
            vec![Evt::Right {
                key: "a".into(),
                x: 9.0,
                y: 8.0
            }]
        );
        assert!(i.pointer(Ptr::Up, 9.0, 8.0, 30, "a").is_empty());
        assert_eq!(
            i.pointer(Ptr::RightDown, 1.0, 2.0, 40, ""),
            vec![Evt::Empty {
                x: 1.0,
                y: 2.0,
                right: true
            }]
        );
    }

    #[test]
    fn select_tap_is_add_not_tap() {
        let mut i = In::new(48.0);
        assert!(!i.select_on());
        i.set_select(true);
        assert!(i.select_on());
        i.pointer(Ptr::Down, 0.0, 0.0, 0, "a");
        assert_eq!(
            i.pointer(Ptr::Up, 1.0, 1.0, 100, "a"),
            vec![Evt::SelectAdd { key: "a".into() }]
        );
        i.pointer(Ptr::Down, 3.0, 4.0, 200, "");
        assert_eq!(
            i.pointer(Ptr::Up, 3.0, 4.0, 280, ""),
            vec![Evt::Empty {
                x: 3.0,
                y: 4.0,
                right: false
            }]
        );
        i.pointer(Ptr::Down, 0.0, 0.0, 300, "a");
        assert_eq!(
            i.pointer(Ptr::Move, 20.0, 0.0, 340, "a"),
            vec![Evt::Drag {
                key: "a".into(),
                x: 20.0,
                y: 0.0,
                up: false
            }]
        );
    }

    #[test]
    fn select_long_is_long() {
        let mut i = In::new(48.0);
        i.set_select(true);
        i.pointer(Ptr::Down, 2.0, 3.0, 0, "a");
        assert_eq!(
            i.tick(450),
            vec![Evt::Long {
                key: "a".into(),
                x: 2.0,
                y: 3.0
            }]
        );
    }

    #[test]
    fn empty_up_is_empty() {
        let mut i = In::new(48.0);
        i.pointer(Ptr::Down, 4.0, 7.0, 0, "");
        assert_eq!(
            i.pointer(Ptr::Up, 4.0, 7.0, 120, ""),
            vec![Evt::Empty {
                x: 4.0,
                y: 7.0,
                right: false
            }]
        );
    }

    #[test]
    fn empty_slide_scrolls_not_drag() {
        let mut i = In::new(48.0);
        i.pointer(Ptr::Down, 5.0, 10.0, 0, "");
        assert_eq!(
            i.pointer(Ptr::Move, 5.0, 30.0, 180, ""),
            vec![Evt::Scroll { dy: 20.0 }]
        );
        // Снова от точки Down, не приращение прошлого Move.
        assert_eq!(
            i.pointer(Ptr::Move, 5.0, 36.0, 200, ""),
            vec![Evt::Scroll { dy: 26.0 }]
        );
        assert!(i.pointer(Ptr::Up, 5.0, 40.0, 260, "").is_empty());
        assert!(i.tick(800).is_empty());
        assert_eq!(i.icon_px(), 48.0);
        assert_eq!(
            down_up(&mut i, "b", 100),
            vec![Evt::Tap { key: "b".into() }]
        );
    }

    #[test]
    fn pinch_doubles_from_48_and_clamps() {
        let mut i = In::new(48.0);
        assert_eq!(i.icon_px(), 48.0);
        // Первый палец не в нуле: дистанция между пальцами, не сырая координата.
        i.pointer(Ptr::Down, 10.0, 10.0, 0, "a");
        assert_eq!(
            i.pointer(Ptr::SecondDown, 10.0, 110.0, 5, ""),
            vec![Evt::Pinch { px: 48.0 }]
        );
        assert_eq!(i.icon_px(), 48.0);
        assert!(i.tick(450).is_empty());
        assert_eq!(
            i.pointer(Ptr::SecondMove, 10.0, 210.0, 20, ""),
            vec![Evt::Pinch { px: 96.0 }]
        );
        assert_eq!(i.icon_px(), 96.0);
        assert_eq!(
            i.pointer(Ptr::SecondMove, 10.0, 10_010.0, 30, ""),
            vec![Evt::Pinch { px: 256.0 }]
        );
        assert_eq!(i.icon_px(), 256.0);
        assert!(i.pointer(Ptr::SecondUp, 10.0, 10_010.0, 40, "a").is_empty());
        assert!(i.tick(900).is_empty());
        assert!(i.pointer(Ptr::Up, 10.0, 10.0, 50, "a").is_empty());
    }

    #[test]
    fn second_without_first_is_ignored() {
        let mut i = In::new(48.0);
        assert!(i.pointer(Ptr::SecondDown, 100.0, 0.0, 0, "").is_empty());
        assert!(i.pointer(Ptr::SecondMove, 200.0, 0.0, 1, "").is_empty());
        assert!(i.pointer(Ptr::SecondUp, 200.0, 0.0, 2, "").is_empty());
        assert_eq!(i.icon_px(), 48.0);
    }

    #[test]
    fn wheel_ctrl_zooms_plain_scrolls() {
        let mut i = In::new(48.0);
        let ev = i.pointer(
            Ptr::Wheel {
                ctrl: true,
                dy: 1.0,
            },
            0.0,
            0.0,
            0,
            "",
        );
        let px = i.icon_px();
        assert!((px - 48.0 * 1.1).abs() < 1e-4);
        assert_eq!(ev, vec![Evt::ZoomWheel { px }]);
        let held = px;
        assert_eq!(
            i.pointer(
                Ptr::Wheel {
                    ctrl: false,
                    dy: 6.0
                },
                0.0,
                0.0,
                1,
                ""
            ),
            vec![Evt::Scroll { dy: 6.0 }]
        );
        assert_eq!(i.icon_px(), held);
        assert_eq!(
            i.pointer(
                Ptr::Wheel {
                    ctrl: false,
                    dy: -2.5
                },
                0.0,
                0.0,
                2,
                ""
            ),
            vec![Evt::Scroll { dy: -2.5 }]
        );
        assert_eq!(i.icon_px(), held);
        let ev = i.pointer(
            Ptr::Wheel {
                ctrl: true,
                dy: -1.0,
            },
            0.0,
            0.0,
            3,
            "",
        );
        let px2 = i.icon_px();
        assert!((px2 - held / 1.1).abs() < 1e-4);
        assert_eq!(ev, vec![Evt::ZoomWheel { px: px2 }]);
    }

    #[test]
    fn icon_px_clamped() {
        assert_eq!(In::new(4.0).icon_px(), 16.0);
        assert_eq!(In::new(400.0).icon_px(), 256.0);
        assert_eq!(In::new(f32::NAN).icon_px(), 48.0);
        let mut i = In::new(240.0);
        i.pointer(
            Ptr::Wheel {
                ctrl: true,
                dy: 1.0,
            },
            0.0,
            0.0,
            0,
            "",
        );
        assert_eq!(i.icon_px(), 256.0);
        let mut i = In::new(17.0);
        i.pointer(
            Ptr::Wheel {
                ctrl: true,
                dy: -1.0,
            },
            0.0,
            0.0,
            0,
            "",
        );
        assert_eq!(i.icon_px(), 16.0);
        let mut i = In::new(48.0);
        for _ in 0..40 {
            i.pointer(
                Ptr::Wheel {
                    ctrl: true,
                    dy: 3.0,
                },
                0.0,
                0.0,
                0,
                "",
            );
        }
        assert_eq!(i.icon_px(), 256.0);
        for _ in 0..80 {
            i.pointer(
                Ptr::Wheel {
                    ctrl: true,
                    dy: -120.0,
                },
                0.0,
                0.0,
                0,
                "",
            );
        }
        assert_eq!(i.icon_px(), 16.0);
    }

    #[test]
    fn hover_does_not_repeat() {
        let mut i = In::new(48.0);
        assert_eq!(
            i.pointer(Ptr::Move, 0.0, 0.0, 0, "a"),
            vec![Evt::Hover { key: "a".into() }]
        );
        assert!(i.pointer(Ptr::Move, 2.0, 2.0, 5, "a").is_empty());
        assert_eq!(
            i.pointer(Ptr::Move, 3.0, 3.0, 6, ""),
            vec![Evt::Hover { key: String::new() }]
        );
        i.pointer(Ptr::Down, 3.0, 3.0, 10, "a");
        assert!(i.pointer(Ptr::Move, 4.0, 4.0, 20, "b").is_empty());
    }

    #[test]
    fn cancel_drops_gesture() {
        let mut i = In::new(48.0);
        i.set_select(true);
        i.pointer(Ptr::Down, 0.0, 0.0, 0, "a");
        assert!(i.pointer(Ptr::Cancel, 1.0, 1.0, 10, "a").is_empty());
        assert!(i.tick(500).is_empty());
        assert!(i.pointer(Ptr::Up, 0.0, 0.0, 20, "a").is_empty());
        assert!(i.select_on());
        assert_eq!(i.icon_px(), 48.0);
    }
}
