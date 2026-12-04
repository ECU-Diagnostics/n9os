//! Экран USSD: поле кода, ответ сети, отправка и отмена.
//! Координаты — физические пиксели, как у остальных экранов n9-sms.

use n9_gfx::{Color, TextStyle, Weight};

use crate::pen::{Pen, ICON_BACK};
use crate::theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UssdHit {
    None,
    Send,
    Cancel,
    Back,
}

pub struct UssdUi {
    pub command: String,
    pub reply: String,
    pub error: String,
    pub followup: bool,
    caret: usize,
}

impl UssdUi {
    pub fn new() -> Self {
        Self {
            command: String::new(),
            reply: String::new(),
            error: String::new(),
            followup: false,
            caret: 0,
        }
    }

    pub fn demo() -> Self {
        Self {
            command: "*100#".into(),
            reply: "Баланс: 50 с. Для подробностей отправьте 1.".into(),
            error: String::new(),
            followup: true,
            caret: 5,
        }
    }

    pub fn set_command(&mut self, s: String) {
        self.caret = s.chars().count();
        self.command = s;
    }

    /// `error` непустой — в карточке он вместо `reply` (цветом ошибки).
    /// `followup` включает «Ответить» и «Отмена».
    pub fn set_reply(&mut self, reply: &str, followup: bool, error: &str) {
        self.reply = reply.to_string();
        self.followup = followup;
        self.error = error.to_string();
    }

    pub fn insert(&mut self, text: &str) {
        let mut chars: Vec<char> = self.command.chars().collect();
        let at = self.caret.min(chars.len());
        for (i, ch) in text.chars().enumerate() {
            chars.insert(at + i, ch);
        }
        self.caret = at + text.chars().count();
        self.command = chars.into_iter().collect();
    }

    pub fn backspace(&mut self) {
        let mut chars: Vec<char> = self.command.chars().collect();
        if self.caret == 0 || chars.is_empty() {
            return;
        }
        let at = self.caret.min(chars.len());
        chars.remove(at - 1);
        self.caret = at - 1;
        self.command = chars.into_iter().collect();
    }

    /// Escape закрывает экран (`true`). Поле и ответ не меняет.
    pub fn on_sym(&mut self, sym: &str) -> bool {
        sym == "Escape"
    }

    pub fn draw(&self, p: &mut Pen) {
        let (w, _) = p.size();
        p.clear(theme::BG);
        let pad = theme::dp(16.0);

        let back = back_rect();
        p.round(back.0, back.1, back.2, back.3, theme::dp(14.0), theme::TILE);
        p.icon(
            ICON_BACK,
            back.0 + theme::dp(24.0),
            back.1 + back.3 * 0.5,
            theme::dp(22.0),
            theme::TEXT,
        );
        let back_px = theme::dp(16.0);
        let back_label = "Назад";
        p.draw(
            back.0 + theme::dp(44.0),
            back.1 + (back.3 - p.line_h(back_px)) * 0.5,
            back_label,
            back_px,
            theme::TEXT,
            true,
        );

        let title_px = theme::dp(22.0);
        let title_x = back.0 + back.2 + theme::dp(12.0);
        let title_max = (w - title_x - pad).max(1.0);
        let title = p.fit("USSD", title_px, title_max, true);
        p.draw(
            title_x,
            back.1 + (back.3 - p.line_h(title_px)) * 0.5,
            &title,
            title_px,
            theme::TEXT,
            true,
        );

        let sub = if self.followup {
            "Сеть ждёт ответ"
        } else {
            "Код вида *100#"
        };
        let sub_px = theme::dp(14.0);
        let sub_y = header_h() + theme::dp(4.0);
        p.draw(pad, sub_y, sub, sub_px, theme::TEXT_DIM, false);

        let field = field_rect(w);
        p.round(
            field.0,
            field.1,
            field.2,
            field.3,
            theme::dp(14.0),
            theme::SURFACE,
        );
        let shown = if self.command.is_empty() {
            if self.followup {
                "Цифра или код ответа"
            } else {
                "Например *100#"
            }
        } else {
            self.command.as_str()
        };
        let col = if self.command.is_empty() {
            theme::TEXT_DIM
        } else {
            theme::TEXT
        };
        let field_px = theme::dp(18.0);
        let field_text = p.fit(shown, field_px, (field.2 - theme::dp(28.0)).max(1.0), false);
        p.draw(
            field.0 + theme::dp(14.0),
            field.1 + (field.3 - p.line_h(field_px)) * 0.5,
            &field_text,
            field_px,
            col,
            false,
        );

        let send = send_rect(w);
        p.round(
            send.0,
            send.1,
            send.2,
            send.3,
            theme::dp(14.0),
            theme::PRIMARY,
        );
        let label = if self.followup {
            "Ответить"
        } else {
            "Запросить"
        };
        draw_btn_label(p, send, label, theme::TEXT);

        if self.followup {
            let c = cancel_rect(w);
            p.round(c.0, c.1, c.2, c.3, theme::dp(14.0), theme::TILE);
            draw_btn_label(p, c, "Отмена", theme::TEXT);
        }

        let (body, body_col) = if !self.error.is_empty() {
            (self.error.as_str(), theme::ERROR)
        } else if self.reply.is_empty() {
            ("Ответ сети появится здесь", theme::TEXT_DIM)
        } else {
            (self.reply.as_str(), theme::TEXT)
        };
        let reply_px = theme::dp(16.0);
        let inset = theme::dp(14.0);
        let text_w = (w - pad * 2.0 - inset * 2.0).max(1.0);
        let lines = wrap_reply(p, body, reply_px, text_w);
        let lh = p.line_h(reply_px);
        let card_y = card_top(w);
        let card_h = inset * 2.0 + lh * lines.len().max(1) as f32;
        p.round(
            pad,
            card_y,
            (w - pad * 2.0).max(0.0),
            card_h,
            theme::dp(16.0),
            theme::SURFACE,
        );
        let mut y = card_y + inset;
        for line in &lines {
            p.draw(pad + inset, y, line, reply_px, body_col, false);
            y += lh;
        }
    }

    /// `w` и `h` — размер холста последнего `draw` (физические пиксели), не константа 1080.
    pub fn hit(&self, x: f32, y: f32, w: f32, h: f32) -> UssdHit {
        if x < 0.0 || y < 0.0 || x >= w || y >= h {
            return UssdHit::None;
        }
        let back = back_rect();
        if inside(back, x, y) {
            return UssdHit::Back;
        }
        let send = send_rect(w);
        if inside(send, x, y) {
            return UssdHit::Send;
        }
        if self.followup {
            let c = cancel_rect(w);
            if inside(c, x, y) {
                return UssdHit::Cancel;
            }
        }
        UssdHit::None
    }
}

impl Default for UssdUi {
    fn default() -> Self {
        Self::new()
    }
}

fn header_h() -> f32 {
    theme::dp(64.0)
}

fn back_rect() -> (f32, f32, f32, f32) {
    let bh = theme::dp(48.0);
    let y = (header_h() - bh) * 0.5;
    (theme::dp(8.0), y, theme::dp(120.0), bh)
}

fn field_rect(w: f32) -> (f32, f32, f32, f32) {
    let pad = theme::dp(16.0);
    let y = header_h() + theme::dp(28.0);
    (pad, y, (w - pad * 2.0).max(0.0), theme::dp(52.0))
}

fn send_rect(w: f32) -> (f32, f32, f32, f32) {
    let pad = theme::dp(16.0);
    let field = field_rect(w);
    let y = field.1 + field.3 + theme::dp(12.0);
    let avail = (w - pad * 3.0).max(0.0);
    (pad, y, avail * 0.62, theme::dp(48.0))
}

fn cancel_rect(w: f32) -> (f32, f32, f32, f32) {
    let pad = theme::dp(16.0);
    let send = send_rect(w);
    let x = send.0 + send.2 + pad;
    (x, send.1, (w - pad - x).max(0.0), send.3)
}

fn card_top(w: f32) -> f32 {
    let send = send_rect(w);
    send.1 + send.3 + theme::dp(16.0)
}

fn draw_btn_label(p: &mut Pen, r: (f32, f32, f32, f32), label: &str, color: [u8; 4]) {
    let px = theme::dp(16.0);
    let max_w = (r.2 - theme::dp(16.0)).max(1.0);
    let fitted = p.fit(label, px, max_w, true);
    let tw = p.width(&fitted, px, true);
    let x = r.0 + (r.2 - tw) * 0.5;
    let y = r.1 + (r.3 - p.line_h(px)) * 0.5;
    p.draw(x, y, &fitted, px, color, true);
}

/// До 8 строк. Дальше gfx дописывает «…» на последней, а не обрезает весь текст в одну.
fn wrap_reply(p: &mut Pen, text: &str, px: f32, max_w: f32) -> Vec<String> {
    let st = TextStyle::new(px.max(1.0), Weight::Regular, Color::rgba(0, 0, 0, 255));
    let lines = p.c.wrap(text, &st, max_w.max(1.0), 8);
    if lines.is_empty() {
        vec![String::new()]
    } else {
        lines
    }
}

fn inside(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    r.2 > 0.0 && r.3 > 0.0 && x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_and_hits() {
        let mut ui = UssdUi::new();
        ui.insert("*100");
        ui.insert("#");
        assert_eq!(ui.command, "*100#");
        ui.backspace();
        assert_eq!(ui.command, "*100");
        ui.insert("#");
        let (x, y, w, h) = send_rect(1080.0);
        assert_eq!(
            ui.hit(x + w * 0.5, y + h * 0.5, 1080.0, 2244.0),
            UssdHit::Send
        );
        assert_eq!(ui.hit(10.0, 10.0, 1080.0, 2244.0), UssdHit::None);
        let (bx, by, bw, bh) = back_rect();
        assert_eq!(
            ui.hit(bx + bw * 0.5, by + bh * 0.5, 1080.0, 2244.0),
            UssdHit::Back
        );
        // Точка у правого края кнопки на 1080 не попадает в более узкую кнопку.
        assert_eq!(
            ui.hit(x + w - 1.0, y + h * 0.5, 720.0, 2244.0),
            UssdHit::None
        );
        let narrow = send_rect(720.0);
        assert_eq!(
            ui.hit(
                narrow.0 + narrow.2 * 0.5,
                narrow.1 + narrow.3 * 0.5,
                720.0,
                2244.0
            ),
            UssdHit::Send
        );
        assert_eq!(ui.hit(x + w * 0.5, y + h * 0.5, 1080.0, y), UssdHit::None);

        ui.set_reply("Баланс: 50 с", true, "");
        assert!(ui.followup);
        assert_eq!(ui.reply, "Баланс: 50 с");
        assert!(ui.error.is_empty());
        let (cx, cy, cw, ch) = cancel_rect(1080.0);
        assert_eq!(
            ui.hit(cx + cw * 0.5, cy + ch * 0.5, 1080.0, 2244.0),
            UssdHit::Cancel
        );
        assert_eq!(ui.hit(x + 1.0, y + 1.0, 1080.0, 2244.0), UssdHit::Send);
        ui.set_reply("", false, "нет модема");
        assert!(!ui.followup);
        assert_eq!(ui.error, "нет модема");
        assert_eq!(
            ui.hit(cx + cw * 0.5, cy + ch * 0.5, 1080.0, 2244.0),
            UssdHit::None
        );

        let d = UssdUi::demo();
        assert!(d.followup);
        assert!(d.reply.contains('5'));
    }

    #[test]
    fn escape_closes_demo_balance_stays() {
        let mut ui = UssdUi::demo();
        assert!(ui.reply.contains("Баланс: 50 с"));
        assert!(!ui.on_sym("Return"));
        assert!(!ui.on_sym("BackSpace"));
        assert!(!ui.on_sym("a"));
        assert_eq!(ui.command, "*100#");
        assert_eq!(ui.reply, "Баланс: 50 с. Для подробностей отправьте 1.");
        assert!(ui.on_sym("Escape"));
        assert_eq!(ui.command, "*100#");
        assert!(ui.reply.contains("Баланс: 50 с"));
    }

    #[test]
    fn long_network_reply_wraps() {
        let mut gfx = n9_gfx::Gfx::new().expect("gfx");
        let mut n = 0usize;
        let mut last = String::new();
        let text = "Баланс: 50 с. Подробности: отправьте 1. ".repeat(30);
        crate::pen::render_cpu(&mut gfx, 1080, 2244, |p| {
            let lines = wrap_reply(p, &text, theme::dp(16.0), theme::dp(280.0));
            n = lines.len();
            last = lines.last().cloned().unwrap_or_default();
            let short = wrap_reply(p, "Баланс: 50 с", theme::dp(16.0), theme::dp(400.0));
            assert_eq!(short, vec!["Баланс: 50 с".to_string()]);
            let mut ui = UssdUi::demo();
            ui.set_reply(&text, true, "");
            ui.draw(p);
        });
        assert!(n > 1, "длинный ответ не должен схлопываться в одну строку");
        assert!(n <= 8);
        assert!(last.contains('\u{2026}'));
    }
}
