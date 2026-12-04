//! Экран разговора: без звука, динамик, клавиатура DTMF, удержание, сброс.
//! Рисование в dp через `Gfx`. Жест срабатывает на Up.
use crate::canvas::{Gfx, Ptr};
use crate::theme::{self, icon};
use crate::ui_chrome::{
    blob, fit_title, identity, in_circle, phone_wh, pressed, dist2, HANG_LIFT, HANG_R, ROW_MARGIN, ROW_R,
};
use crate::ui_pad::KeyGeom;
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InCallAction {
    None,
    Mute,
    Speaker,
    Keypad,
    Hold,
    /// Второй звонок на удержании становится активным.
    Swap,
    Hangup,
    Digit(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hot {
    Mute,
    Keypad,
    Speaker,
    Hold,
    Swap,
    Hangup,
    Hide,
    Digit(char),
}

pub struct InCallUi {
    pub name: String,
    pub number: String,
    pub elapsed_s: u32,
    pub muted: bool,
    pub speaker: bool,
    pub held: bool,
    /// Второй звонок на удержании (имя или номер): плашка «поменять».
    pub other: Option<String>,
    pub dtmf_open: bool,
    pub tones: String,
    stage: Stage,
    w: Cell<f32>,
    h: Cell<f32>,
    hot: Option<Hot>,
}

/// Кадр поверх обычного разговора. `Live` — demo и жест как раньше.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Live,
    Dialing,
    Ringing,
    Ended,
    Busy,
    Failed,
}

impl InCallUi {
    pub fn demo() -> Self {
        let (w, h) = phone_wh();
        Self {
            name: "Айгерим".into(),
            number: "+996 555 010 203".into(),
            elapsed_s: 76,
            muted: false,
            speaker: true,
            held: false,
            other: None,
            dtmf_open: false,
            tones: String::new(),
            stage: Stage::Live,
            w: Cell::new(w),
            h: Cell::new(h),
            hot: None,
        }
    }

    /// «Набор…», номер, сброс. Таймера ещё нет.
    pub fn dialing() -> Self {
        let mut ui = Self::demo();
        ui.stage = Stage::Dialing;
        ui.elapsed_s = 0;
        ui.speaker = false;
        ui
    }

    /// Исходящий: абонент вызывается, «Гудки…».
    pub fn ringing_out() -> Self {
        let mut ui = Self::dialing();
        ui.stage = Stage::Ringing;
        ui
    }

    pub fn held_demo() -> Self {
        let mut ui = Self::demo();
        ui.held = true;
        ui
    }

    /// Микрофон выключен, таймер идёт, громкая выключена.
    pub fn muted_demo() -> Self {
        let mut ui = Self::demo();
        ui.muted = true;
        ui.speaker = false;
        ui
    }

    pub fn ended_demo() -> Self {
        let mut ui = Self::demo();
        ui.stage = Stage::Ended;
        ui
    }

    pub fn busy_demo() -> Self {
        let mut ui = Self::dialing();
        ui.stage = Stage::Busy;
        ui
    }

    pub fn failed_demo() -> Self {
        let mut ui = Self::dialing();
        ui.stage = Stage::Failed;
        ui
    }

    /// Живое окно: «Набор…», «Гудки…» или разговор с таймером.
    /// Кадры «завершён», «занят» и «не дозвонились» остаются у конструкторов дампа.
    pub fn set_phase_caption(&mut self, dialing: bool, ringing: bool) {
        self.stage = if dialing {
            Stage::Dialing
        } else if ringing {
            Stage::Ringing
        } else {
            Stage::Live
        };
    }

    pub fn hangup_at(w: f32, h: f32) -> (f32, f32) {
        (w * 0.5, h - HANG_LIFT)
    }

    /// Центр левой кнопки ряда (микрофон), даже когда ряд скрыт DTMF.
    pub fn mute_at(w: f32, h: f32) -> (f32, f32) {
        row_centers(w, h)[0]
    }

    pub fn draw(&self, g: &mut Gfx) {
        let w = g.w_dp();
        let h = g.h_dp();
        self.w.set(w);
        self.h.set(h);
        g.clear(theme::BG);
        match self.stage {
            Stage::Live => self.draw_live(g, w, h),
            Stage::Dialing => self.draw_setup(g, w, h, "Набор…"),
            Stage::Ringing => self.draw_setup(g, w, h, "Гудки…"),
            Stage::Ended => self.draw_ended(g, w, h),
            Stage::Busy => self.draw_setup(g, w, h, "Абонент занят"),
            Stage::Failed => self.draw_setup(g, w, h, "Не дозвонились"),
        }
    }

    fn draw_live(&self, g: &mut Gfx, w: f32, h: f32) {
        let cx = w * 0.5;
        let status_y = self.draw_who(g, w);
        if self.held {
            g.title_center(cx, status_y, "на удержании", 20.0, theme::TEXT);
        } else {
            g.title_center(cx, status_y, &fmt_elapsed(self.elapsed_s), 20.0, theme::TEXT);
        }

        if self.dtmf_open {
            self.draw_dtmf(g, w, h);
        } else {
            self.draw_other(g, w, h);
            self.draw_row(g, w, h);
        }
        self.draw_hangup(g, w, h);
    }

    /// Набор, гудки, занято и недозвон: статус вместо таймера и красный сброс.
    fn draw_setup(&self, g: &mut Gfx, w: f32, h: f32, status: &str) {
        let cx = w * 0.5;
        let status_y = self.draw_who(g, w);
        g.title_center(cx, status_y, status, 22.0, theme::TEXT);
        self.draw_hangup(g, w, h);
    }

    fn draw_ended(&self, g: &mut Gfx, w: f32, h: f32) {
        let cx = w * 0.5;
        let status_y = self.draw_who(g, w);
        g.title_center(cx, status_y, "Вызов завершён", 22.0, theme::TEXT);
        g.title_center(cx, status_y + 40.0, &fmt_elapsed(self.elapsed_s), 32.0, theme::TEXT);
        self.draw_close(g, w, h);
    }

    fn draw_who(&self, g: &mut Gfx, w: f32) -> f32 {
        let cx = w * 0.5;
        let (hero, sub) = identity(&self.name, &self.number);
        let hero_dp = fit_title(g, hero, 32.0, 20.0, w - 48.0);
        g.title_center(cx, 108.0, hero, hero_dp, theme::TEXT);
        if let Some(number) = sub {
            g.text_center(cx, 150.0, number, 16.0, theme::TEXT2);
            178.0
        } else {
            156.0
        }
    }

    fn draw_hangup(&self, g: &mut Gfx, w: f32, h: f32) {
        let (hx, hy) = Self::hangup_at(w, h);
        let fill = if self.hot == Some(Hot::Hangup) { pressed(theme::ERROR) } else { theme::ERROR };
        blob(g, hx, hy, HANG_R, fill, icon::CALL_END, 30.0, theme::ON_ERROR);
        g.text_center(hx, hy + HANG_R + 8.0, "сброс", 12.0, theme::TEXT2);
    }

    fn draw_close(&self, g: &mut Gfx, w: f32, h: f32) {
        let (x, y, bw, bh) = close_box(w, h);
        let fill = if self.hot == Some(Hot::Hangup) { pressed(theme::PRIMARY) } else { theme::PRIMARY };
        g.round_rect(x, y, bw, bh, bh * 0.5, fill);
        let size = 18.0;
        g.title_center(x + bw * 0.5, y + (bh - size) * 0.5 - 1.0, "Закрыть", size, theme::TEXT);
    }

    pub fn pointer(&mut self, phase: Ptr, x: f32, y: f32) -> InCallAction {
        match phase {
            Ptr::Down => {
                self.hot = self.hot_at(x, y);
                InCallAction::None
            }
            Ptr::Move => {
                self.hot = self.hot_at(x, y);
                InCallAction::None
            }
            Ptr::Up => {
                let hot = self.hot_at(x, y);
                self.hot = None;
                match hot {
                    Some(Hot::Mute) => InCallAction::Mute,
                    Some(Hot::Speaker) => InCallAction::Speaker,
                    Some(Hot::Keypad) | Some(Hot::Hide) => InCallAction::Keypad,
                    Some(Hot::Hold) => InCallAction::Hold,
                    Some(Hot::Swap) => InCallAction::Swap,
                    Some(Hot::Hangup) => InCallAction::Hangup,
                    Some(Hot::Digit(c)) => InCallAction::Digit(c),
                    None => InCallAction::None,
                }
            }
        }
    }

    /// Клавиатура без Wayland. Escape и BackSpace — сброс на экране разговора
    /// (на «Вызов завершён» то же действие закрывает кадр). Цифра — только при открытых тонах.
    pub fn on_key(&mut self, sym: &str) -> InCallAction {
        match sym {
            "Escape" | "BackSpace" => InCallAction::Hangup,
            "m" | "M" => InCallAction::Mute,
            "s" | "S" => InCallAction::Speaker,
            "h" | "H" => InCallAction::Hold,
            "w" | "W" if self.other.is_some() => InCallAction::Swap,
            "k" | "K" => InCallAction::Keypad,
            _ => key_digit(sym)
                .filter(|_| self.dtmf_open)
                .map(InCallAction::Digit)
                .unwrap_or(InCallAction::None),
        }
    }

    /// Плашка второго звонка: «на удержании: Имя». Нажатие меняет звонки местами.
    fn draw_other(&self, g: &mut Gfx, w: f32, h: f32) {
        let Some(name) = &self.other else { return };
        let (x, y, bw, bh) = other_box(w, h);
        let fill = if self.hot == Some(Hot::Swap) { pressed(theme::TILE) } else { theme::TILE };
        g.round_rect(x, y, bw, bh, bh * 0.5, fill);
        let shown: String = name.chars().take(20).collect();
        let text = format!("на удержании: {shown}");
        g.title_center(x + bw * 0.5, y + (bh - 16.0) * 0.5 - 1.0, &text, 16.0, theme::TEXT);
        g.text_center(x + bw * 0.5, y + bh + 6.0, "нажмите, чтобы поменять", 12.0, theme::TEXT2);
    }

    fn draw_row(&self, g: &mut Gfx, w: f32, h: f32) {
        let centers = row_centers(w, h);
        let icons = [
            if self.muted { icon::MIC_OFF } else { icon::MIC },
            icon::DIALPAD,
            icon::SPEAKER,
            if self.held { icon::PLAY } else { icon::PAUSE },
        ];
        let on = [self.muted, false, self.speaker, self.held];
        let labels = row_labels(self.muted, self.speaker, self.held);
        let hots = [Hot::Mute, Hot::Keypad, Hot::Speaker, Hot::Hold];
        for i in 0..4 {
            let (cx, cy) = centers[i];
            let bg = if on[i] { theme::PRIMARY } else { theme::TILE };
            let bg = if self.hot == Some(hots[i]) { pressed(bg) } else { bg };
            let fg = theme::TEXT;
            g.circle(cx, cy, ROW_R, bg);
            g.icon(cx, cy, icons[i], 26.0, fg);
            // Включённое состояние — тёмный TEXT, чтобы его было видно не только по кругу.
            let label_c = if on[i] { theme::TEXT } else { theme::TEXT2 };
            g.text_center(cx, cy + ROW_R + 8.0, labels[i], 12.0, label_c);
        }
    }

    fn draw_dtmf(&self, g: &mut Gfx, w: f32, h: f32) {
        let geom = KeyGeom::centered(w, h * 0.34);
        let (hide_cx, hide_top, hide_right) = hide_anchor(&geom, w, h);
        let tones_y = geom.origin_y - 30.0;
        if !self.tones.is_empty() {
            let max_w = if hide_right { w - 148.0 } else { w - 48.0 };
            let mid = if hide_right { (24.0 + (hide_cx - 52.0)) * 0.5 } else { w * 0.5 };
            let shown = tail_fit(g, &spaced_tones(&self.tones), 16.0, max_w.max(40.0));
            g.text_center(mid, tones_y, &shown, 16.0, theme::TEXT);
        }
        let pressed = match self.hot {
            Some(Hot::Digit(c)) => Some(c),
            _ => None,
        };
        geom.draw(g, pressed);
        let hide_col = if self.hot == Some(Hot::Hide) { theme::TEXT } else { theme::TEXT2 };
        g.text_center(hide_cx, hide_top, "скрыть", 14.0, hide_col);
    }

    fn hot_at(&self, x: f32, y: f32) -> Option<Hot> {
        let w = self.w.get();
        let h = self.h.get();
        if self.stage == Stage::Ended {
            return in_close(w, h, x, y).then_some(Hot::Hangup);
        }
        let (hx, hy) = Self::hangup_at(w, h);
        if self.stage != Stage::Live {
            return in_circle(x, y, hx, hy, HANG_R).then_some(Hot::Hangup);
        }
        if self.dtmf_open {
            if in_circle(x, y, hx, hy, HANG_R) {
                return Some(Hot::Hangup);
            }
            let geom = KeyGeom::centered(w, h * 0.34);
            if let Some(c) = geom.hit(x, y) {
                return Some(Hot::Digit(c));
            }
            let (cx, top, _) = hide_anchor(&geom, w, h);
            // Подпись 14 dp, зона касания 48 dp по высоте.
            if (x - cx).abs() <= 72.0 && (y - (top + 7.0)).abs() <= 24.0 {
                return Some(Hot::Hide);
            }
            return None;
        }

        let mut best: Option<(Hot, f32)> = None;
        let mut consider = |hot: Hot, cx: f32, cy: f32, r: f32| {
            let d2 = dist2(x, y, cx, cy);
            if d2 <= r * r && best.as_ref().map(|(_, b)| d2 < *b).unwrap_or(true) {
                best = Some((hot, d2));
            }
        };
        consider(Hot::Hangup, hx, hy, HANG_R);
        if self.other.is_some() {
            let (bx, by, bw, bh) = other_box(w, h);
            if x >= bx && x <= bx + bw && y >= by && y <= by + bh {
                return Some(Hot::Swap);
            }
        }
        let centers = row_centers(w, h);
        let hots = [Hot::Mute, Hot::Keypad, Hot::Speaker, Hot::Hold];
        for i in 0..4 {
            consider(hots[i], centers[i].0, centers[i].1, ROW_R);
        }
        best.map(|(hot, _)| hot)
    }
}

/// Слева направо: микрофон, клавиши, динамик, удержание.
/// Включённый флаг называется состоянием: «без звука», «громкая», «удержание».
fn row_labels(muted: bool, speaker: bool, held: bool) -> [&'static str; 4] {
    [
        if muted { "без звука" } else { "микрофон" },
        "клавиши",
        if speaker { "громкая" } else { "динамик" },
        if held { "удержание" } else { "удержать" },
    ]
}

/// Плашка второго звонка над рядом кнопок: x, y, ширина, высота (высота касания 48 dp).
fn other_box(w: f32, h: f32) -> (f32, f32, f32, f32) {
    let bw = (w - 48.0).clamp(48.0, 320.0);
    let bh = 48.0;
    let y = (row_centers(w, h)[0].1 - ROW_R - 40.0 - bh).max(0.0);
    (((w - bw) * 0.5).max(0.0), y, bw, bh)
}

/// «Закрыть»: высота 56 dp, не уже 48.
fn close_box(w: f32, h: f32) -> (f32, f32, f32, f32) {
    let bw = (w - 32.0).clamp(48.0, 220.0);
    let bh = 56.0;
    let x = ((w - bw) * 0.5).max(0.0);
    let y = (InCallUi::hangup_at(w, h).1 - bh * 0.5).max(0.0);
    (x, y, bw, bh)
}

fn in_close(w: f32, h: f32, x: f32, y: f32) -> bool {
    let (bx, by, bw, bh) = close_box(w, h);
    x >= bx && x <= bx + bw && y >= by && y <= by + bh
}

fn key_digit(sym: &str) -> Option<char> {
    let mut chars = sym.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    if c.is_ascii_digit() || c == '*' || c == '#' {
        Some(c)
    } else {
        None
    }
}

fn row_centers(w: f32, h: f32) -> [(f32, f32); 4] {
    let y = h * 0.58;
    let left = (ROW_MARGIN + ROW_R).min(w * 0.5);
    let right = (w - ROW_MARGIN - ROW_R).max(left);
    let step = (right - left) / 3.0;
    [(left, y), (left + step, y), (left + 2.0 * step, y), (right, y)]
}

fn hide_anchor(geom: &KeyGeom, w: f32, h: f32) -> (f32, f32, bool) {
    let pad_bottom = geom.origin_y + 4.0 * geom.key + 3.0 * geom.gap;
    let hang_top = h - HANG_LIFT - HANG_R;
    let text_h = 14.0;
    let free = hang_top - pad_bottom;
    if free >= text_h + 12.0 {
        (w * 0.5, pad_bottom + (free - text_h) * 0.5, false)
    } else {
        (w - 56.0, geom.origin_y - 30.0, true)
    }
}

fn fmt_elapsed(total: u32) -> String {
    let sec = total % 60;
    if total >= 3600 {
        let h = total / 3600;
        let m = (total % 3600) / 60;
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{}:{sec:02}", total / 60)
    }
}

fn spaced_tones(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_mul(2));
    for (i, c) in s.chars().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn tail_fit(g: &mut Gfx, s: &str, size: f32, max_w: f32) -> String {
    if g.text_width(s, size) <= max_w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut start = chars.len();
    let mut acc = String::new();
    while start > 0 {
        start -= 1;
        acc.insert(0, chars[start]);
        if g.text_width(&acc, size) > max_w {
            acc.remove(0);
            break;
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Ptr;

    fn calling(w: f32, h: f32) -> InCallUi {
        let ui = InCallUi::demo();
        ui.w.set(w);
        ui.h.set(h);
        ui
    }

    #[test]
    fn demo_and_elapsed() {
        let call = InCallUi::demo();
        assert_eq!(call.name, "Айгерим");
        assert_eq!(call.number, "+996 555 010 203");
        assert_eq!(call.elapsed_s, 76);
        assert!(call.speaker);
        assert!(!call.muted && !call.held && !call.dtmf_open);
        assert!(call.tones.is_empty());
        assert_eq!(fmt_elapsed(0), "0:00");
        assert_eq!(fmt_elapsed(76), "1:16");
        assert_eq!(fmt_elapsed(61), "1:01");
        assert_eq!(fmt_elapsed(3599), "59:59");
        assert_eq!(fmt_elapsed(3600), "1:00:00");
        assert_eq!(fmt_elapsed(3661), "1:01:01");
        assert_eq!(
            row_labels(false, true, false),
            ["микрофон", "клавиши", "громкая", "удержать"]
        );
        assert_eq!(
            row_labels(true, true, true),
            ["без звука", "клавиши", "громкая", "удержание"]
        );
    }

    #[test]
    fn anchor_points_match_spec() {
        assert_eq!(InCallUi::hangup_at(400.0, 700.0), (200.0, 700.0 - 148.0));
        assert_eq!(InCallUi::mute_at(400.0, 700.0), (36.0 + 32.0, 700.0 * 0.58));
    }

    #[test]
    fn incall_buttons_on_up_only() {
        let mut ui = calling(400.0, 700.0);
        assert!(!ui.dtmf_open);
        let (hx, hy) = InCallUi::hangup_at(400.0, 700.0);
        let (mx, my) = InCallUi::mute_at(400.0, 700.0);
        assert_eq!(ui.pointer(Ptr::Down, hx, hy), InCallAction::None);
        assert_eq!(ui.pointer(Ptr::Move, hx, hy), InCallAction::None);
        assert_eq!(ui.pointer(Ptr::Up, hx, hy), InCallAction::Hangup);
        assert_eq!(ui.pointer(Ptr::Up, mx, my), InCallAction::Mute);

        assert_eq!(ui.pointer(Ptr::Up, hx, hy + 36.0), InCallAction::Hangup);
        assert_eq!(ui.pointer(Ptr::Up, hx, hy + 38.0), InCallAction::None);
        assert_eq!(ui.pointer(Ptr::Up, mx + 32.0, my), InCallAction::Mute);

        let row = row_centers(400.0, 700.0);
        let want = [InCallAction::Mute, InCallAction::Keypad, InCallAction::Speaker, InCallAction::Hold];
        for (i, (x, y)) in row.iter().enumerate() {
            assert_eq!(ui.pointer(Ptr::Up, *x, *y), want[i]);
        }
        assert!(!ui.dtmf_open);
    }

    #[test]
    fn incall_dtmf_keeps_hangup() {
        let mut ui = calling(400.0, 700.0);
        ui.dtmf_open = true;
        let (x, y) = InCallUi::hangup_at(400.0, 700.0);
        assert_eq!(ui.pointer(Ptr::Up, x, y), InCallAction::Hangup);
        assert!(ui.dtmf_open);
    }

    #[test]
    fn state_frames_keep_demo_fields() {
        let demo = InCallUi::demo();
        assert_eq!(demo.stage, Stage::Live);
        assert_eq!(demo.elapsed_s, 76);
        assert!(demo.speaker);
        assert!(!demo.dtmf_open);

        let dial = InCallUi::dialing();
        assert_eq!(dial.stage, Stage::Dialing);
        assert_eq!(dial.elapsed_s, 0);
        assert_eq!(dial.name, "Айгерим");
        assert_eq!(dial.number, "+996 555 010 203");
        assert!(!dial.speaker);

        let ring = InCallUi::ringing_out();
        assert_eq!(ring.stage, Stage::Ringing);
        assert_eq!(ring.elapsed_s, 0);

        let held = InCallUi::held_demo();
        assert!(held.held);
        assert!(held.speaker);
        assert_eq!(held.elapsed_s, 76);
        assert_eq!(held.stage, Stage::Live);

        let muted = InCallUi::muted_demo();
        assert!(muted.muted);
        assert!(!muted.speaker);
        assert_eq!(muted.elapsed_s, 76);
        assert!(!muted.held && !muted.dtmf_open);

        let ended = InCallUi::ended_demo();
        assert_eq!(ended.stage, Stage::Ended);
        assert_eq!(ended.elapsed_s, 76);
        assert_eq!(ended.name, "Айгерим");

        assert_eq!(InCallUi::busy_demo().stage, Stage::Busy);
        assert_eq!(InCallUi::failed_demo().stage, Stage::Failed);

        let w = crate::theme::PHYS_W as f32 / crate::theme::SCALE;
        let h = crate::theme::PHYS_H as f32 / crate::theme::SCALE;
        let (_, _, bw, bh) = close_box(w, h);
        assert!(bw >= 48.0 && bh >= 48.0);
        let (x, y, bw, bh) = close_box(392.0, 851.0);
        assert!(bw >= 48.0 && bh >= 48.0);
        assert!(x >= 0.0 && y >= 0.0);
        assert!(x + bw <= 392.0);
        assert!(y + bh <= 851.0);
    }

    #[test]
    fn ended_close_and_dialing_hangup_only() {
        let mut ended = InCallUi::ended_demo();
        ended.w.set(392.0);
        ended.h.set(851.0);
        let (x, y, bw, bh) = close_box(392.0, 851.0);
        assert_eq!(ended.pointer(Ptr::Down, x + 4.0, y + 4.0), InCallAction::None);
        assert_eq!(ended.pointer(Ptr::Up, x + bw * 0.5, y + bh * 0.5), InCallAction::Hangup);
        assert_eq!(ended.pointer(Ptr::Up, 8.0, 8.0), InCallAction::None);
        let (mx, my) = InCallUi::mute_at(392.0, 851.0);
        assert_eq!(ended.pointer(Ptr::Up, mx, my), InCallAction::None);

        let mut dial = InCallUi::dialing();
        dial.w.set(400.0);
        dial.h.set(700.0);
        let (hx, hy) = InCallUi::hangup_at(400.0, 700.0);
        let (mx, my) = InCallUi::mute_at(400.0, 700.0);
        assert_eq!(dial.pointer(Ptr::Up, hx, hy), InCallAction::Hangup);
        assert_eq!(dial.pointer(Ptr::Up, mx, my), InCallAction::None);
    }

    #[test]
    fn keys_hangup_mute_and_dtmf_digits() {
        let mut ui = InCallUi::demo();
        assert_eq!(ui.on_key("Escape"), InCallAction::Hangup);
        assert_eq!(ui.on_key("BackSpace"), InCallAction::Hangup);
        assert_eq!(ui.on_key("m"), InCallAction::Mute);
        assert_eq!(ui.on_key("M"), InCallAction::Mute);
        assert_eq!(ui.on_key("s"), InCallAction::Speaker);
        assert_eq!(ui.on_key("S"), InCallAction::Speaker);
        assert_eq!(ui.on_key("h"), InCallAction::Hold);
        assert_eq!(ui.on_key("H"), InCallAction::Hold);
        assert_eq!(ui.on_key("k"), InCallAction::Keypad);
        assert_eq!(ui.on_key("K"), InCallAction::Keypad);
        assert_eq!(ui.on_key("1"), InCallAction::None);
        assert_eq!(ui.on_key("*"), InCallAction::None);
        assert_eq!(ui.on_key("#"), InCallAction::None);
        assert_eq!(ui.on_key("x"), InCallAction::None);
        assert_eq!(ui.on_key("Return"), InCallAction::None);
        assert!(!ui.muted);
        assert!(ui.speaker);
        assert!(!ui.dtmf_open);

        ui.dtmf_open = true;
        assert_eq!(ui.on_key("0"), InCallAction::Digit('0'));
        assert_eq!(ui.on_key("9"), InCallAction::Digit('9'));
        assert_eq!(ui.on_key("*"), InCallAction::Digit('*'));
        assert_eq!(ui.on_key("#"), InCallAction::Digit('#'));
        assert_eq!(ui.on_key("12"), InCallAction::None);
        assert_eq!(ui.on_key("m"), InCallAction::Mute);
        assert_eq!(ui.on_key("Escape"), InCallAction::Hangup);
        assert!(ui.tones.is_empty());
    }

    #[test]
    fn second_call_pill_swaps() {
        let (w, h) = (400.0, 700.0);
        let mut ui = calling(w, h);
        let (bx, by, bw, bh) = other_box(w, h);
        let (x, y) = (bx + bw * 0.5, by + bh * 0.5);
        // Без второго звонка плашки нет.
        ui.pointer(Ptr::Down, x, y);
        assert_eq!(ui.pointer(Ptr::Up, x, y), InCallAction::None);
        assert_eq!(ui.on_key("w"), InCallAction::None);
        ui.other = Some("Нурлан".into());
        ui.pointer(Ptr::Down, x, y);
        assert_eq!(ui.pointer(Ptr::Up, x, y), InCallAction::Swap);
        assert_eq!(ui.on_key("w"), InCallAction::Swap);
        // Плашка не залезает на ряд кнопок и не под сброс.
        let (_, ry) = row_centers(w, h)[0];
        assert!(by + bh < ry - ROW_R);
        let (mx, my) = row_centers(w, h)[0];
        ui.pointer(Ptr::Down, mx, my);
        assert_eq!(ui.pointer(Ptr::Up, mx, my), InCallAction::Mute);
    }
}
