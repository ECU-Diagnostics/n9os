//! Экран входящего вызова. app_id окна — `n9-callui` (ставит main, не этот модуль).
//! Рисование в dp через `Gfx`. Жест срабатывает на Up.
use crate::canvas::{Gfx, Ptr};
use crate::theme::{self, icon};
use crate::ui_chrome::{
    blob, dist2, fit_title, identity, in_circle, phone_wh, pressed, DRAG_MAX, IN_LIFT, IN_R, SWIPE_UP,
};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallGesture {
    None,
    Answer,
    /// Только при втором входящем: сбросить текущий разговор и принять новый.
    ReleaseAnswer,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Answer,
    Reject,
}

pub struct IncomingUi {
    pub name: String,
    pub number: String,
    /// Второй входящий, пока текущий разговор уже на удержании.
    pub waiting: bool,
    /// Нажатие началось на кнопке «сбросить и принять».
    release_down: bool,
    /// Размер последнего кадра. `draw` берёт `&self`, а `pointer` размера не получает.
    w: Cell<f32>,
    h: Cell<f32>,
    arm: Option<Side>,
    down_y: f32,
    /// На сколько dp круг уехал вверх за пальцем, не больше 110.
    offset: f32,
}

impl IncomingUi {
    pub fn demo() -> Self {
        let (w, h) = phone_wh();
        Self {
            name: "Айгерим".into(),
            number: "+996 555 010 203".into(),
            waiting: false,
            release_down: false,
            w: Cell::new(w),
            h: Cell::new(h),
            arm: None,
            down_y: 0.0,
            offset: 0.0,
        }
    }

    /// Второй входящий поверх текущего: Нурлан, текущий разговор на удержании.
    pub fn waiting_demo() -> Self {
        let mut ui = Self::demo();
        ui.name = "Нурлан".into();
        ui.number = "+996 555 010 204".into();
        ui.waiting = true;
        ui
    }

    /// Кнопка «Сбросить и принять» (только при втором входящем): x, y, ширина, высота.
    pub fn release_box(w: f32, h: f32) -> (f32, f32, f32, f32) {
        let bw = (w - 48.0).clamp(48.0, 300.0);
        let bh = 48.0;
        let (_, ry) = Self::reject_at(w, h);
        let y = (ry - IN_R - 28.0 - 24.0 - bh).max(0.0);
        (((w - bw) * 0.5).max(0.0), y, bw, bh)
    }

    fn in_release(&self, x: f32, y: f32) -> bool {
        if !self.waiting {
            return false;
        }
        let (bx, by, bw, bh) = Self::release_box(self.w.get(), self.h.get());
        x >= bx && x <= bx + bw && y >= by && y <= by + bh
    }

    pub fn answer_at(w: f32, h: f32) -> (f32, f32) {
        (w * 0.72, h - IN_LIFT)
    }

    pub fn reject_at(w: f32, h: f32) -> (f32, f32) {
        (w * 0.28, h - IN_LIFT)
    }

    pub fn draw(&self, g: &mut Gfx) {
        let w = g.w_dp();
        let h = g.h_dp();
        self.w.set(w);
        self.h.set(h);
        g.clear(theme::BG);

        let cx = w * 0.5;
        g.text_center(cx, 120.0, "Входящий вызов", 16.0, theme::TEXT2);

        let (hero, sub) = identity(&self.name, &self.number);
        let hero_dp = fit_title(g, hero, 40.0, 22.0, w - 48.0);
        g.title_center(cx, 168.0, hero, hero_dp, theme::TEXT);
        if let Some(number) = sub {
            g.text_center(cx, 222.0, number, 18.0, theme::TEXT2);
        }
        if self.waiting {
            let line_y = if sub.is_some() { 260.0 } else { 222.0 };
            g.title_center(cx, line_y, "текущий на удержании", 18.0, theme::TEXT);
        }

        if self.waiting {
            let (bx, by, bw, bh) = Self::release_box(w, h);
            let fill = if self.release_down { pressed(theme::TILE) } else { theme::TILE };
            g.round_rect(bx, by, bw, bh, bh * 0.5, fill);
            g.title_center(bx + bw * 0.5, by + (bh - 16.0) * 0.5 - 1.0, "Сбросить и принять", 16.0, theme::TEXT);
        }
        let (rx, ry) = Self::reject_at(w, h);
        let (ax, ay) = Self::answer_at(w, h);
        g.text_center(cx, ry - IN_R - 28.0, "свайп вверх или нажмите", 13.0, theme::TEXT2);

        let reject_hot = self.arm == Some(Side::Reject);
        let answer_hot = self.arm == Some(Side::Answer);
        let reject_dy = if reject_hot { self.offset } else { 0.0 };
        let answer_dy = if answer_hot { self.offset } else { 0.0 };
        // TILE почти равен BG. След того же радиуса и центра — ACTIVE.
        if reject_dy > 0.0 {
            g.circle(rx, ry, IN_R, theme::ACTIVE);
        }
        if answer_dy > 0.0 {
            g.circle(ax, ay, IN_R, theme::ACTIVE);
        }
        let reject_fill = if reject_hot { pressed(theme::ERROR) } else { theme::ERROR };
        let answer_fill = if answer_hot { pressed(theme::ANSWER) } else { theme::ANSWER };
        blob(g, rx, ry - reject_dy, IN_R, reject_fill, icon::CALL_END, 32.0, theme::ON_ERROR);
        blob(g, ax, ay - answer_dy, IN_R, answer_fill, icon::CALL, 32.0, theme::ON_ANSWER);

        let label_y = ry + IN_R + 12.0;
        g.text_center(rx, label_y, "Отклонить", 14.0, theme::TEXT);
        g.text_center(ax, label_y, "Ответить", 14.0, theme::TEXT);
    }

    pub fn pointer(&mut self, phase: Ptr, x: f32, y: f32) -> CallGesture {
        let w = self.w.get();
        let h = self.h.get();
        match phase {
            Ptr::Down => {
                self.release_down = self.in_release(x, y);
                self.arm = if self.release_down { None } else { side_at(w, h, x, y) };
                self.down_y = y;
                self.offset = 0.0;
                CallGesture::None
            }
            Ptr::Move => {
                if self.arm.is_some() {
                    self.offset = (self.down_y - y).clamp(0.0, DRAG_MAX);
                }
                CallGesture::None
            }
            Ptr::Up => {
                if std::mem::take(&mut self.release_down) {
                    self.offset = 0.0;
                    return if self.in_release(x, y) { CallGesture::ReleaseAnswer } else { CallGesture::None };
                }
                let side = self.arm.take();
                let moved_up = self.down_y - y;
                self.offset = 0.0;
                let Some(side) = side else {
                    return CallGesture::None;
                };
                let (cx, cy) = match side {
                    Side::Answer => Self::answer_at(w, h),
                    Side::Reject => Self::reject_at(w, h),
                };
                // Тап в исходном круге или палец ушёл вверх больше чем на 48 dp.
                if moved_up > SWIPE_UP || in_circle(x, y, cx, cy, IN_R) {
                    match side {
                        Side::Answer => CallGesture::Answer,
                        Side::Reject => CallGesture::Reject,
                    }
                } else {
                    CallGesture::None
                }
            }
        }
    }

    /// Клавиатура без Wayland. Return и KP_Enter — ответить, Escape — отклонить.
    pub fn on_key(&mut self, sym: &str) -> CallGesture {
        match sym {
            "Return" | "KP_Enter" => CallGesture::Answer,
            "r" | "R" if self.waiting => CallGesture::ReleaseAnswer,
            "Escape" => CallGesture::Reject,
            _ => CallGesture::None,
        }
    }
}

fn side_at(w: f32, h: f32, x: f32, y: f32) -> Option<Side> {
    let (ax, ay) = IncomingUi::answer_at(w, h);
    let (rx, ry) = IncomingUi::reject_at(w, h);
    let da = dist2(x, y, ax, ay);
    let dr = dist2(x, y, rx, ry);
    let r2 = IN_R * IN_R;
    match (da <= r2, dr <= r2) {
        (true, true) => Some(if da <= dr { Side::Answer } else { Side::Reject }),
        (true, false) => Some(Side::Answer),
        (false, true) => Some(Side::Reject),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Ptr;

    fn incoming(w: f32, h: f32) -> IncomingUi {
        let ui = IncomingUi::demo();
        ui.w.set(w);
        ui.h.set(h);
        ui
    }

    #[test]
    fn demo_name() {
        let inc = IncomingUi::demo();
        assert_eq!(inc.name, "Айгерим");
        assert_eq!(inc.number, "+996 555 010 203");
    }

    #[test]
    fn anchor_points_match_spec() {
        assert_eq!(IncomingUi::answer_at(400.0, 700.0), (400.0 * 0.72, 700.0 - 150.0));
        assert_eq!(IncomingUi::reject_at(400.0, 700.0), (400.0 * 0.28, 700.0 - 150.0));
    }

    #[test]
    fn incoming_tap_answer_and_reject() {
        let mut ui = incoming(400.0, 700.0);
        let (x, y) = IncomingUi::answer_at(400.0, 700.0);
        assert_eq!(ui.pointer(Ptr::Down, x, y), CallGesture::None);
        assert_eq!(ui.pointer(Ptr::Up, x, y), CallGesture::Answer);

        let (x, y) = IncomingUi::reject_at(400.0, 700.0);
        assert_eq!(ui.pointer(Ptr::Down, x, y), CallGesture::None);
        assert_eq!(ui.pointer(Ptr::Up, x, y), CallGesture::Reject);

        // Край круга — ещё попадание, сразу за ним — уже нет.
        let (x, y) = IncomingUi::answer_at(400.0, 700.0);
        ui.pointer(Ptr::Down, x + 40.0, y);
        assert_eq!(ui.pointer(Ptr::Up, x + 40.0, y), CallGesture::Answer);
        ui.pointer(Ptr::Down, x + 41.0, y);
        assert_eq!(ui.pointer(Ptr::Up, x + 41.0, y), CallGesture::None);
    }

    #[test]
    fn incoming_swipe_up_answers_and_caps_drag() {
        let mut ui = incoming(400.0, 700.0);
        let (x, y) = IncomingUi::answer_at(400.0, 700.0);
        assert_eq!(ui.pointer(Ptr::Down, x, y), CallGesture::None);
        assert_eq!(ui.pointer(Ptr::Move, x, y - 80.0), CallGesture::None);
        assert_eq!(ui.offset, 80.0);
        assert_eq!(ui.pointer(Ptr::Up, x, y - 80.0), CallGesture::Answer);
        assert_eq!(ui.offset, 0.0);

        ui.pointer(Ptr::Down, x, y);
        ui.pointer(Ptr::Move, x, y - 200.0);
        assert_eq!(ui.offset, 110.0);
        assert_eq!(ui.pointer(Ptr::Up, x, y - 200.0), CallGesture::Answer);
        assert_eq!(ui.offset, 0.0);
        assert!(ui.arm.is_none());
    }

    #[test]
    fn incoming_empty_and_short_drag_are_none() {
        let mut ui = incoming(400.0, 700.0);
        assert_eq!(ui.pointer(Ptr::Down, 8.0, 8.0), CallGesture::None);
        assert_eq!(ui.pointer(Ptr::Up, 8.0, 8.0), CallGesture::None);

        // Up внутри круга без предшествующего Down в нём не считается тапом.
        let (x, y) = IncomingUi::answer_at(400.0, 700.0);
        ui.pointer(Ptr::Down, 8.0, 8.0);
        assert_eq!(ui.pointer(Ptr::Up, x, y), CallGesture::None);

        // Подъём меньше 48 и точка снаружи исходного круга — отмена.
        ui.pointer(Ptr::Down, x, y);
        ui.pointer(Ptr::Move, x, y + 40.0);
        assert_eq!(ui.offset, 0.0);
        assert_eq!(ui.pointer(Ptr::Up, x + 40.0, y - 30.0), CallGesture::None);
        assert_eq!(ui.offset, 0.0);
    }

    #[test]
    fn waiting_demo_keeps_answer_anchors_and_keys() {
        let mut demo = IncomingUi::demo();
        assert!(!demo.waiting);
        let mut ui = IncomingUi::waiting_demo();
        assert!(ui.waiting);
        assert_eq!(ui.name, "Нурлан");
        assert_eq!(ui.number, "+996 555 010 204");
        ui.w.set(400.0);
        ui.h.set(700.0);
        let (x, y) = IncomingUi::answer_at(400.0, 700.0);
        assert_eq!(ui.pointer(Ptr::Down, x, y), CallGesture::None);
        assert_eq!(ui.pointer(Ptr::Up, x, y), CallGesture::Answer);
        assert_eq!(ui.on_key("Return"), CallGesture::Answer);
        assert_eq!(ui.on_key("KP_Enter"), CallGesture::Answer);
        assert_eq!(ui.on_key("Escape"), CallGesture::Reject);
        assert_eq!(ui.on_key("BackSpace"), CallGesture::None);
        assert_eq!(ui.on_key("m"), CallGesture::None);
        assert_eq!(demo.on_key("Return"), CallGesture::Answer);
    }

    #[test]
    fn release_button_only_when_waiting() {
        let (w, h) = (400.0, 700.0);
        let (bx, by, bw, bh) = IncomingUi::release_box(w, h);
        let (x, y) = (bx + bw * 0.5, by + bh * 0.5);
        let mut plain = incoming(w, h);
        plain.pointer(Ptr::Down, x, y);
        assert_eq!(plain.pointer(Ptr::Up, x, y), CallGesture::None);
        assert_eq!(plain.on_key("r"), CallGesture::None);

        let mut ui = incoming(w, h);
        ui.waiting = true;
        assert_eq!(ui.pointer(Ptr::Down, x, y), CallGesture::None);
        assert_eq!(ui.pointer(Ptr::Up, x, y), CallGesture::ReleaseAnswer);
        // Палец ушёл с кнопки — отмена.
        ui.pointer(Ptr::Down, x, y);
        assert_eq!(ui.pointer(Ptr::Up, 5.0, 5.0), CallGesture::None);
        assert_eq!(ui.on_key("r"), CallGesture::ReleaseAnswer);
        // Кнопка не перекрывает круги ответа и отказа.
        let (ax, ay) = IncomingUi::answer_at(w, h);
        assert!(!(ax >= bx && ax <= bx + bw && ay >= by && ay <= by + bh));
        ui.pointer(Ptr::Down, ax, ay);
        assert_eq!(ui.pointer(Ptr::Up, ax, ay), CallGesture::Answer);
    }
}
