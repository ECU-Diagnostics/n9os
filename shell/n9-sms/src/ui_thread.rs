//! Экран беседы: пузыри как в Google Messages, поле ввода и скрепка.
//! Пиксели вложений не декодируем: над текстом только чип «изображение» / «файл».
use crate::pen::{Pen, ICON_BACK, ICON_SEND};
use crate::input::{Editor, Focus};
use crate::model::Message;
use crate::theme;
use crate::timefmt::{bubble_time, date_label};

/// Material «attach_file» — скрепка, не картинка вложения.
const ICON_ATTACH: char = n9_gfx::icons::names::ATTACH_FILE;

pub enum ThreadHit {
    Back,
    Send,
    FocusDraft,
    FocusNumber,
    Attach,
}

struct Mark {
    label: &'static str,
    color: [u8; 4],
}

struct PartView {
    name: String,
    mime: String,
}

struct Row {
    outgoing: bool,
    body: String,
    ts_ms: i64,
    /// Подпись под исходящим. Входящие без подписи.
    mark: Option<Mark>,
    date: Option<String>,
    /// Чип над текстом. Картинку не рисуем.
    part: Option<PartView>,
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

struct Chrome {
    back: Rect,
    send: Rect,
    attach: Rect,
    draft: Rect,
    number_strip: Rect,
    number_box: Rect,
    header_h: f32,
    panel_y: f32,
    panel_h: f32,
    view_top: f32,
    view_bot: f32,
    counter_h: f32,
}

pub struct ThreadUi {
    peer: String,
    title: String,
    is_new: bool,
    focus: Focus,
    draft: Editor,
    number: Editor,
    rows: Vec<Row>,
    scroll: f32,
    max_scroll: f32,
    /// Первый кадр прижимает ленту к последним сообщениям.
    snap_bottom: bool,
    /// Строка под заголовком. Пустая — кадр как раньше, полосу не рисуем.
    notice: String,
    canvas_w: f32,
    canvas_h: f32,
    caret: (f32, f32, f32, f32),
    caret_valid: bool,
}

impl ThreadUi {
    pub fn from_messages(peer: &str, title: &str, msgs: &[Message], now_ms: i64) -> Self {
        let rows = rows_from(msgs, now_ms);
        let max_scroll = rough_max(&rows, false);
        Self {
            peer: peer.to_string(),
            title: title.to_string(),
            is_new: false,
            focus: Focus::Draft,
            draft: Editor::new(),
            number: Editor::new(),
            rows,
            scroll: max_scroll,
            max_scroll,
            snap_bottom: true,
            notice: String::new(),
            canvas_w: theme::PHYS_W,
            canvas_h: theme::PHYS_H,
            caret: (0.0, 0.0, 2.0, theme::dp(24.0)),
            caret_valid: false,
        }
    }

    pub fn new_conversation() -> Self {
        Self {
            peer: String::new(),
            title: "Новое сообщение".into(),
            is_new: true,
            focus: Focus::Number,
            draft: Editor::new(),
            number: Editor::new(),
            rows: Vec::new(),
            scroll: 0.0,
            max_scroll: 0.0,
            snap_bottom: false,
            notice: String::new(),
            canvas_w: theme::PHYS_W,
            canvas_h: theme::PHYS_H,
            caret: (0.0, 0.0, 2.0, theme::dp(24.0)),
            caret_valid: false,
        }
    }

    /// Кадр MMS: входящее «фото.png», исходящее «отчёт.pdf» (доставлено) и отдельное failed.
    /// Длинная кириллица остаётся телом входящего и переносится, как обычный пузырь.
    pub fn demo_mms() -> Self {
        let now = crate::timefmt::DEMO_NOW_MS;
        let peer = crate::model::demo::PEER_MAMA;
        let incoming = Message {
            id: 1,
            peer: peer.into(),
            body: crate::model::demo::LONG_RU.into(),
            ts_ms: now - 120_000,
            outgoing: false,
            read: true,
            mm_path: None,
            status: "received".into(),
        };
        let delivered = Message {
            id: 2,
            peer: peer.into(),
            body: "Отчёт во вложении".into(),
            ts_ms: now - 60_000,
            outgoing: true,
            read: true,
            mm_path: None,
            status: "delivered".into(),
        };
        let failed = Message {
            id: 3,
            peer: peer.into(),
            body: "Повтор".into(),
            ts_ms: now,
            outgoing: true,
            read: true,
            mm_path: None,
            status: "failed".into(),
        };
        let mut ui = Self::from_messages(peer, "Мама", &[incoming, delivered, failed], now);
        for row in &mut ui.rows {
            if !row.outgoing {
                row.part = Some(PartView { name: "фото.png".into(), mime: "image/png".into() });
            } else if row.mark.as_ref().map(|m| m.label) == Some("доставлено") {
                row.part = Some(PartView { name: "отчёт.pdf".into(), mime: "application/pdf".into() });
            }
        }
        ui
    }

    pub fn draw(&mut self, fonts: &mut Pen) {
        let (w, h) = fonts.size();
        if w < 1.0 || h < 1.0 {
            return;
        }
        self.canvas_w = w;
        self.canvas_h = h;
        fonts.clear(theme::BG);
        let draft_shown = self.draft.display();
        let ch = chrome(w, h, self.is_new, counter_band(&draft_shown));
        self.layout_scroll(fonts, w, ch.view_top, ch.view_bot);

        fonts.clip(0.0, ch.view_top.floor(), w, ch.view_bot.ceil() - ch.view_top.floor());
        self.draw_bubbles(fonts, w, ch.view_top);
        fonts.unclip();

        fonts.rect(0.0, 0.0, w, ch.header_h, theme::BG);
        let back_cx = ch.back.x + ch.back.w * 0.5;
        let back_cy = ch.back.y + ch.back.h * 0.5;
        fonts.icon(ICON_BACK, back_cx, back_cy, theme::dp(24.0), theme::TEXT);
        let title_px = theme::dp(18.0);
        let tx = ch.back.x + ch.back.w + theme::dp(8.0);
        let title_max = (w - tx - theme::dp(16.0)).max(1.0);
        let title = fonts.fit(&self.title, title_px, title_max, true);
        let ty = (ch.header_h - fonts.line_h(title_px)) * 0.5;
        fonts.draw(tx, ty, &title, title_px, theme::TEXT, true);

        if self.is_new {
            fonts.rect(0.0, ch.number_strip.y, w, ch.number_strip.h, theme::BG);
            let b = ch.number_box;
            fonts.round(b.x, b.y, b.w, b.h, theme::dp(16.0), theme::SURFACE);
            let label_px = theme::dp(12.0);
            let label = "Кому";
            let label_w = fonts.width(label, label_px, false);
            let ly = b.y + (b.h - fonts.line_h(label_px)) * 0.5;
            fonts.draw(b.x + theme::dp(12.0), ly, label, label_px, theme::TEXT_DIM, false);
            let text_x = b.x + theme::dp(12.0) + label_w + theme::dp(8.0);
            let field = Rect { x: text_x, y: b.y, w: (b.x + b.w - theme::dp(12.0) - text_x).max(1.0), h: b.h };
            let shown = self.number.display();
            let caret_b = self.number.caret();
            let rect = draw_line(
                fonts,
                field,
                0.0,
                &shown,
                caret_b,
                theme::dp(16.0),
                theme::TEXT,
                if shown.is_empty() { Some("Номер") } else { None },
                self.focus == Focus::Number && self.number.caret_visible(),
            );
            if self.focus == Focus::Number {
                self.caret = rect;
                self.caret_valid = true;
            }
        }

        fonts.rect(0.0, ch.panel_y, w, ch.panel_h, theme::BG);
        let d = ch.draft;
        fonts.round(d.x, d.y, d.w, d.h, theme::dp(20.0), theme::SURFACE);
        let caret_b = self.draft.caret();
        let rect = draw_line(
            fonts,
            d,
            theme::dp(12.0),
            &draft_shown,
            caret_b,
            theme::dp(16.0),
            theme::TEXT,
            if draft_shown.is_empty() { Some("Сообщение") } else { None },
            self.focus == Focus::Draft && self.draft.caret_visible(),
        );
        if self.focus == Focus::Draft || !self.is_new {
            self.caret = rect;
            self.caret_valid = true;
        }
        if ch.counter_h > 0.0 {
            if let Some(hint) = segment_hint(&draft_shown) {
                let px = theme::dp(12.0);
                let lh = fonts.line_h(px);
                let top = ch.panel_y + ch.panel_h - ch.counter_h;
                let y = top + (ch.counter_h - lh).max(0.0) * 0.5;
                fonts.draw(d.x + theme::dp(12.0), y, &hint, px, theme::TEXT_DIM, false);
            }
        }

        let acx = ch.attach.x + ch.attach.w * 0.5;
        let acy = ch.attach.y + ch.attach.h * 0.5;
        fonts.circle(acx, acy, ch.attach.w * 0.5, theme::TILE);
        fonts.icon(ICON_ATTACH, acx, acy, theme::dp(24.0), theme::TEXT);

        let send_col = if self.can_send() { theme::PRIMARY } else { theme::TILE };
        let icon_col = if self.can_send() { theme::TEXT } else { theme::TEXT_DIM };
        let scx = ch.send.x + ch.send.w * 0.5;
        let scy = ch.send.y + ch.send.h * 0.5;
        fonts.circle(scx, scy, ch.send.w * 0.5, send_col);
        fonts.icon(ICON_SEND, scx, scy, theme::dp(22.0), icon_col);
        self.draw_notice(fonts, w, ch.view_top);
    }

    pub fn set_notice(&mut self, text: &str) {
        self.notice = text.to_string();
    }

    fn draw_notice(&self, fonts: &mut Pen, w: f32, view_top: f32) {
        if self.notice.is_empty() {
            return;
        }
        let px = theme::dp(14.0);
        let y = view_top + theme::dp(8.0);
        let x = theme::dp(16.0);
        let bw = (w - theme::dp(32.0)).max(theme::dp(48.0));
        let bh = theme::dp(40.0);
        fonts.round(x, y, bw, bh, theme::dp(12.0), theme::SURFACE);
        let max_w = (bw - theme::dp(16.0)).max(1.0);
        let text = fonts.fit(&self.notice, px, max_w, false);
        let ty = y + (bh - fonts.line_h(px)) * 0.5;
        fonts.draw(x + theme::dp(8.0), ty, &text, px, theme::ERROR, false);
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<ThreadHit> {
        let ch = chrome(self.canvas_w, self.canvas_h, self.is_new, counter_band(&self.draft.display()));
        if inside(ch.back, x, y) {
            return Some(ThreadHit::Back);
        }
        if inside(ch.send, x, y) {
            return Some(ThreadHit::Send);
        }
        if inside(ch.attach, x, y) {
            return Some(ThreadHit::Attach);
        }
        if self.is_new && inside(ch.number_strip, x, y) {
            return Some(ThreadHit::FocusNumber);
        }
        if inside(ch.draft, x, y) {
            return Some(ThreadHit::FocusDraft);
        }
        None
    }

    pub fn scroll_by(&mut self, dy_px: f32) {
        // Палец вниз — контент едет вниз, к началу ленты.
        self.snap_bottom = false;
        self.scroll = (self.scroll - dy_px).max(0.0);
        if self.scroll > self.max_scroll {
            self.scroll = self.max_scroll;
        }
    }

    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    pub fn set_scroll(&mut self, v: f32) {
        self.snap_bottom = false;
        self.scroll = v.max(0.0);
    }

    pub fn focused_editor(&mut self) -> &mut Editor {
        match self.focus {
            Focus::Number => &mut self.number,
            Focus::Draft => &mut self.draft,
        }
    }

    pub fn peer(&self) -> &str {
        &self.peer
    }

    pub fn is_new(&self) -> bool {
        self.is_new
    }

    pub fn replace_messages(&mut self, msgs: &[Message], now_ms: i64) {
        self.rows = rows_from(msgs, now_ms);
    }

    pub fn draft_text(&self) -> &str {
        self.draft.text()
    }

    pub fn number_text(&self) -> &str {
        self.number.text()
    }

    pub fn set_focus(&mut self, f: Focus) {
        self.focus = f;
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    pub fn surrounding_focused(&self) -> (String, i32, i32) {
        match self.focus {
            Focus::Number => self.number.surrounding(),
            Focus::Draft => self.draft.surrounding(),
        }
    }

    pub fn cursor_rect_logical(&self, canvas_w: f32, canvas_h: f32, logical_w: f32, logical_h: f32) -> (i32, i32, i32, i32) {
        let cw = if canvas_w > 1.0 { canvas_w } else { theme::PHYS_W };
        let chh = if canvas_h > 1.0 { canvas_h } else { theme::PHYS_H };
        let (x, y, w, h) = if self.caret_valid && (self.canvas_w - cw).abs() < 0.5 && (self.canvas_h - chh).abs() < 0.5 {
            self.caret
        } else {
            self.caret_fallback(cw, chh)
        };
        let sx = logical_w / cw;
        let sy = logical_h / chh;
        let lw = ((w * sx).round() as i32).max(1);
        let lh = ((h * sy).round() as i32).max(1);
        ((x * sx).round() as i32, (y * sy).round() as i32, lw, lh)
    }

    pub fn can_send(&self) -> bool {
        let draft_ok = !self.draft.text().trim().is_empty();
        let number_ok = !self.is_new || !self.number.text().trim().is_empty();
        draft_ok && number_ok
    }

    /// Хит скрепки, физические пиксели: x, y, w, h. Сторона — 48 dp.
    pub fn attach_hit_box(&self) -> (f32, f32, f32, f32) {
        let ch = chrome(self.canvas_w, self.canvas_h, self.is_new, counter_band(&self.draft.display()));
        (ch.attach.x, ch.attach.y, ch.attach.w, ch.attach.h)
    }

    fn caret_fallback(&self, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let ch = chrome(w, h, self.is_new, counter_band(&self.draft.display()));
        let field = if self.is_new && self.focus == Focus::Number { ch.number_box } else { ch.draft };
        let caret_h = theme::dp(24.0);
        let y = field.y + (field.h - caret_h) * 0.5;
        (field.x + theme::dp(16.0), y, 2.0, caret_h)
    }

    fn layout_scroll(&mut self, fonts: &mut Pen, w: f32, view_top: f32, view_bot: f32) {
        let content_h = measure_content(fonts, &self.rows, w);
        let view_h = (view_bot - view_top).max(0.0);
        let max = (content_h - view_h).max(0.0);
        self.max_scroll = max;
        if self.snap_bottom {
            self.scroll = max;
            self.snap_bottom = false;
        } else if self.scroll > max {
            self.scroll = max;
        }
    }

    fn draw_bubbles(&mut self, fonts: &mut Pen, w: f32, view_top: f32) {
        let laid = layout_bubbles(fonts, &self.rows, w);
        let mut y = view_top - self.scroll + theme::dp(8.0);
        let pad = theme::dp(10.0);
        let body_px = theme::dp(15.0);
        let time_px = theme::dp(11.0);
        let body_lh = fonts.line_h(body_px);
        let radius = theme::dp(18.0);
        let side = theme::dp(16.0);
        for (row, b) in self.rows.iter().zip(laid.iter()) {
            if let Some(label) = &row.date {
                let px = theme::dp(12.0);
                let tw = fonts.width(label, px, false);
                let th = fonts.line_h(px);
                let tx = (w - tw) * 0.5;
                let ty = y + (b.date_h - th) * 0.5;
                fonts.draw(tx, ty, label, px, theme::TEXT_DIM, false);
            }
            y += b.date_h;
            let x = if row.outgoing { w - side - b.bw } else { side };
            fonts.round(x, y, b.bw, b.bh, radius, if row.outgoing { theme::PRIMARY } else { theme::TILE });
            let fg = theme::TEXT;
            let mut ty = y + pad;
            if let Some(label) = &b.chip {
                let chip_px = theme::dp(12.0);
                let pad_x = theme::dp(8.0);
                let gap = theme::dp(4.0);
                let pill_h = (b.chip_h - gap).max(fonts.line_h(chip_px));
                let text_w = fonts.width(label, chip_px, false);
                let pill_w = (text_w + pad_x * 2.0).min((b.bw - pad * 2.0).max(1.0));
                fonts.round(x + pad, ty, pill_w, pill_h, theme::dp(8.0), theme::SURFACE);
                let ly = ty + (pill_h - fonts.line_h(chip_px)) * 0.5;
                fonts.draw(x + pad + pad_x, ly, label, chip_px, theme::TEXT, false);
                ty += b.chip_h;
            }
            for line in &b.lines {
                fonts.draw(x + pad, ty, line, body_px, fg, false);
                ty += body_lh;
            }
            let tw = fonts.width(&b.time, time_px, false);
            let time_y = y + b.bh - pad - fonts.line_h(time_px);
            let time_c = if row.outgoing { theme::TEXT } else { theme::TEXT_DIM };
            fonts.draw(x + b.bw - pad - tw, time_y, &b.time, time_px, time_c, false);
            y += b.bh;
            if let Some(mark) = &row.mark {
                let mark_px = theme::dp(12.0);
                let lw = fonts.width(mark.label, mark_px, false);
                let lx = x + b.bw - lw;
                fonts.draw(lx, y, mark.label, mark_px, mark.color, false);
                y += b.mark_h;
            }
            y += theme::dp(4.0);
        }
    }
}

struct BubbleGeom {
    date_h: f32,
    bw: f32,
    bh: f32,
    lines: Vec<String>,
    time: String,
    mark_h: f32,
    chip: Option<String>,
    chip_h: f32,
}

fn rows_from(msgs: &[Message], now_ms: i64) -> Vec<Row> {
    let mut order: Vec<&Message> = msgs.iter().collect();
    order.sort_by(|a, b| a.ts_ms.cmp(&b.ts_ms).then(a.id.cmp(&b.id)));
    let mut rows = Vec::with_capacity(order.len());
    let mut prev = String::new();
    for m in order {
        let label = date_label(m.ts_ms, now_ms);
        let date = if label != prev {
            prev.clone_from(&label);
            Some(label)
        } else {
            None
        };
        rows.push(Row {
            outgoing: m.outgoing,
            body: m.body.clone(),
            ts_ms: m.ts_ms,
            mark: mark_of(m),
            date,
            part: None,
        });
    }
    rows
}

fn mark_of(m: &Message) -> Option<Mark> {
    if !m.outgoing {
        return None;
    }
    match m.status.as_str() {
        "pending" => Some(Mark { label: "отправляется", color: theme::TEXT_DIM }),
        "failed" => Some(Mark { label: "не отправлено", color: theme::ERROR }),
        "sent" => Some(Mark { label: "отправлено", color: theme::TEXT_DIM }),
        "delivered" => Some(Mark { label: "доставлено", color: theme::TEXT_DIM }),
        "undelivered" => Some(Mark { label: "не доставлено", color: theme::ERROR }),
        _ => None,
    }
}

fn part_caption(mime: &str, name: &str) -> String {
    let kind = if mime.trim().to_ascii_lowercase().starts_with("image/") {
        "изображение"
    } else {
        "файл"
    };
    format!("{kind} · {name}")
}

/// Подпись чипа, его ширина и высота блока (плашка плюс зазор). 0, если части нет.
fn chip_block(fonts: &mut Pen, part: Option<&PartView>, inner_max: f32) -> (Option<String>, f32, f32) {
    let Some(part) = part else {
        return (None, 0.0, 0.0);
    };
    let px = theme::dp(12.0);
    let pad_x = theme::dp(8.0);
    let gap = theme::dp(4.0);
    let raw = part_caption(&part.mime, &part.name);
    let max_text = (inner_max - pad_x * 2.0).max(1.0);
    let shown = if fonts.width(&raw, px, false) <= max_text + 0.5 {
        raw
    } else {
        fonts.fit(&raw, px, max_text, false)
    };
    let text_w = fonts.width(&shown, px, false).min(max_text);
    let pill_w = (text_w + pad_x * 2.0).min(inner_max);
    let block_h = fonts.line_h(px) + theme::dp(4.0) + gap;
    (Some(shown), pill_w, block_h)
}

/// Подсказка сегментов под полем. Пустая строка — `None`. Текст для отправки не режется.
fn segment_hint(text: &str) -> Option<String> {
    let n = crate::mm::codec::segment_count(text);
    if n == 0 {
        return None;
    }
    let mut s = format!("{n} SMS");
    if crate::mm::codec::needs_ucs2(text) {
        s.push_str(" · юникод");
    }
    Some(s)
}

fn counter_band(text: &str) -> f32 {
    if segment_hint(text).is_none() { 0.0 } else { theme::dp(22.0) }
}

fn chrome(w: f32, h: f32, is_new: bool, counter_h: f32) -> Chrome {
    let header_h = theme::dp(64.0);
    let btn = theme::dp(48.0);
    let back = Rect { x: theme::dp(16.0), y: (header_h - btn) * 0.5, w: btn, h: btn };
    let field_band = theme::dp(64.0);
    let panel_h = field_band + counter_h;
    let panel_y = h - panel_h;
    let send = Rect {
        x: w - theme::dp(16.0) - btn,
        y: panel_y + (field_band - btn) * 0.5,
        w: btn,
        h: btn,
    };
    let gap = theme::dp(12.0);
    let attach = Rect {
        x: theme::dp(16.0),
        y: send.y,
        w: btn,
        h: btn,
    };
    let draft_x = attach.x + attach.w + gap;
    let draft = Rect {
        x: draft_x,
        y: panel_y + gap,
        w: (send.x - gap - draft_x).max(0.0),
        h: (field_band - gap * 2.0).max(0.0),
    };
    let num_h = if is_new { theme::dp(56.0) } else { 0.0 };
    let number_strip = Rect { x: 0.0, y: header_h, w, h: num_h };
    let inset_y = theme::dp(4.0);
    let number_box = Rect {
        x: theme::dp(16.0),
        y: header_h + inset_y,
        w: (w - theme::dp(32.0)).max(0.0),
        h: (num_h - inset_y * 2.0).max(0.0),
    };
    let view_top = header_h + num_h;
    let view_bot = panel_y;
    Chrome {
        back,
        send,
        attach,
        draft,
        number_strip,
        number_box,
        header_h,
        panel_y,
        panel_h,
        view_top,
        view_bot,
        counter_h,
    }
}

fn inside(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
}

fn layout_bubbles(fonts: &mut Pen, rows: &[Row], w: f32) -> Vec<BubbleGeom> {
    let max_w = w * 0.75;
    let pad = theme::dp(10.0);
    let inner_max = (max_w - pad * 2.0).max(8.0);
    let body_px = theme::dp(15.0);
    let time_px = theme::dp(11.0);
    let body_lh = fonts.line_h(body_px);
    let time_lh = fonts.line_h(time_px);
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let lines = wrap_text(fonts, &row.body, body_px, inner_max);
        let time = bubble_time(row.ts_ms);
        let (chip, chip_w, chip_h) = chip_block(fonts, row.part.as_ref(), inner_max);
        let mut inner = fonts.width(&time, time_px, false);
        for line in &lines {
            inner = inner.max(fonts.width(line, body_px, false));
        }
        inner = inner.max(chip_w);
        inner = inner.min(inner_max).max(1.0);
        let text_h = body_lh * lines.len().max(1) as f32;
        let bh = pad + chip_h + text_h + theme::dp(2.0) + time_lh + pad;
        let bw = (inner + pad * 2.0).min(max_w).max(pad * 2.0 + 1.0);
        let date_h = if row.date.is_some() { theme::dp(28.0) } else { 0.0 };
        let mark_h = if row.mark.is_some() { fonts.line_h(theme::dp(12.0)) + theme::dp(2.0) } else { 0.0 };
        out.push(BubbleGeom { date_h, bw, bh, lines, time, mark_h, chip, chip_h });
    }
    out
}

fn measure_content(fonts: &mut Pen, rows: &[Row], w: f32) -> f32 {
    let laid = layout_bubbles(fonts, rows, w);
    let mut h = theme::dp(8.0);
    for b in &laid {
        h += b.date_h + b.bh + b.mark_h + theme::dp(4.0);
    }
    h + theme::dp(8.0)
}

fn rough_max(rows: &[Row], is_new: bool) -> f32 {
    let mut h = theme::dp(8.0);
    for r in rows {
        if r.date.is_some() {
            h += theme::dp(28.0);
        }
        let chars = r.body.chars().count().max(1) as f32;
        let lines = r.body.split('\n').count().max(1) as f32 + (chars / 22.0).floor();
        h += theme::dp(10.0) * 2.0 + lines * theme::dp(22.0) + theme::dp(18.0) + theme::dp(4.0);
        if r.mark.is_some() {
            h += theme::dp(16.0);
        }
    }
    h += theme::dp(8.0);
    let num = if is_new { theme::dp(56.0) } else { 0.0 };
    let view = theme::PHYS_H - theme::dp(64.0) - theme::dp(64.0) - num;
    (h - view).max(0.0)
}

fn wrap_text(fonts: &mut Pen, text: &str, px: f32, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    if text.is_empty() {
        lines.push(String::new());
        return lines;
    }
    for para in text.split('\n') {
        if para.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut line = String::new();
        for word in para.split_whitespace() {
            if line.is_empty() {
                if fonts.width(word, px, false) <= max_w {
                    line = word.to_string();
                } else {
                    let mut parts = break_word(fonts, word, px, max_w);
                    if let Some(last) = parts.pop() {
                        for p in parts {
                            lines.push(p);
                        }
                        line = last;
                    }
                }
            } else if join_fits(fonts, &line, word, px, max_w) {
                line.push(' ');
                line.push_str(word);
            } else {
                lines.push(std::mem::take(&mut line));
                if fonts.width(word, px, false) <= max_w {
                    line = word.to_string();
                } else {
                    let mut parts = break_word(fonts, word, px, max_w);
                    if let Some(last) = parts.pop() {
                        for p in parts {
                            lines.push(p);
                        }
                        line = last;
                    }
                }
            }
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn join_fits(fonts: &mut Pen, line: &str, word: &str, px: f32, max_w: f32) -> bool {
    fonts.width(line, px, false) + fonts.width(" ", px, false) + fonts.width(word, px, false) <= max_w
}

fn break_word(fonts: &mut Pen, word: &str, px: f32, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = word;
    let mut guard = 0;
    while !rest.is_empty() && guard < 10_000 {
        guard += 1;
        if fonts.width(rest, px, false) <= max_w {
            out.push(rest.to_string());
            break;
        }
        let fitted = fonts.fit(rest, px, max_w, false);
        let prefix = fitted.strip_suffix('…').unwrap_or(fitted.as_str());
        if prefix.is_empty() || !rest.starts_with(prefix) || prefix.len() >= rest.len() {
            let n = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(rest.len());
            out.push(rest[..n].to_string());
            rest = &rest[n..];
            continue;
        }
        let n = floor_boundary(prefix, prefix.len());
        if n == 0 {
            let n = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(rest.len());
            out.push(rest[..n].to_string());
            rest = &rest[n..];
            continue;
        }
        out.push(rest[..n].to_string());
        rest = &rest[n..];
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    if i > s.len() {
        i = s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn line_of(s: &str, caret: usize) -> (&str, usize) {
    let caret = floor_boundary(s, caret.min(s.len()));
    let mut start = 0;
    for (i, c) in s.char_indices() {
        if i >= caret {
            break;
        }
        if c == '\n' {
            start = i + c.len_utf8();
        }
    }
    let rest = &s[start..];
    let rel = rest.find('\n').unwrap_or(rest.len());
    let line = &rest[..rel];
    let col = caret.saturating_sub(start).min(line.len());
    (line, floor_boundary(line, col))
}

/// Возвращает физический прямоугольник каретки.
fn draw_line(
    fonts: &mut Pen,
    field: Rect,
    pad_x: f32,
    text: &str,
    caret_byte: usize,
    px: f32,
    color: [u8; 4],
    placeholder: Option<&str>,
    draw_caret: bool,
) -> (f32, f32, f32, f32) {
    let caret_h = theme::dp(24.0);
    let caret_y = field.y + (field.h - caret_h) * 0.5;
    let lh = fonts.line_h(px);
    let ty = field.y + (field.h - lh) * 0.5;
    let left = field.x + pad_x;
    let inner_w = (field.w - pad_x * 2.0).max(1.0);
    let (line, col) = line_of(text, caret_byte);
    let before = &line[..col];
    let before_w = if before.is_empty() { 0.0 } else { fonts.width(before, px, false) };
    let shift = if before_w + 2.0 > inner_w { before_w + 2.0 - inner_w } else { 0.0 };
    fonts.clip(field.x.floor(), field.y.floor(), (field.x + field.w).ceil() - field.x.floor(), (field.y + field.h).ceil() - field.y.floor());
    if text.is_empty() {
        if let Some(ph) = placeholder {
            fonts.draw(left, ty, ph, px, theme::TEXT_DIM, false);
        }
    } else {
        fonts.draw(left - shift, ty, line, px, color, false);
    }
    let caret_x = left + before_w - shift;
    if draw_caret {
        fonts.rect(caret_x, caret_y, 2.0, caret_h, theme::PRIMARY);
    }
    fonts.unclip();
    (caret_x, caret_y, 2.0, caret_h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Message;
    use crate::timefmt::DEMO_NOW_MS;

    fn msg(id: i64, body: &str, outgoing: bool, ts: i64) -> Message {
        Message {
            id,
            peer: "+996555111222".into(),
            body: body.into(),
            ts_ms: ts,
            outgoing,
            read: true,
            mm_path: None,
            status: "received".into(),
        }
    }

    #[test]
    fn new_conversation_send_gate() {
        let mut ui = ThreadUi::new_conversation();
        assert!(ui.is_new());
        assert_eq!(ui.focus(), Focus::Number);
        assert!(!ui.can_send());
        ui.set_focus(Focus::Number);
        ui.focused_editor().insert("+996555111222");
        ui.set_focus(Focus::Draft);
        ui.focused_editor().insert("Привет");
        assert!(ui.can_send());
        assert_eq!(ui.number_text(), "+996555111222");
        assert_eq!(ui.draft_text(), "Привет");
        let (x, y, w, h) = ui.cursor_rect_logical(0.0, 0.0, 393.0, 816.0);
        assert!(w >= 1 && h >= 1, "{x},{y},{w},{h}");
    }

    #[test]
    fn draw_and_hits_and_colors() {
        let now = DEMO_NOW_MS;
        let msgs = [
            msg(1, "Привет", false, now - 60_000),
            msg(2, "Ок", true, now),
        ];
        let mut ui = ThreadUi::from_messages("+996555111222", "Мама", &msgs, now);
        assert_eq!(ui.peer(), "+996555111222");
        let mut gfx = n9_gfx::Gfx::new().expect("gfx");
        let buf = crate::pen::render_cpu(&mut gfx, 1080, 2244, |p| ui.draw(p));

        let back_x = theme::dp(16.0);
        let back_y = (theme::dp(64.0) - theme::dp(48.0)) / 2.0;
        assert!(matches!(ui.hit(back_x + 4.0, back_y + 4.0), Some(ThreadHit::Back)));

        let send_x = 1080.0 - theme::dp(16.0) - theme::dp(48.0);
        let send_y = 2244.0 - theme::dp(64.0) + (theme::dp(64.0) - theme::dp(48.0)) / 2.0;
        assert!(matches!(ui.hit(send_x + 4.0, send_y + 4.0), Some(ThreadHit::Send)));
        assert!(theme::dp(48.0) / theme::SCALE >= 48.0);

        let (ax, ay, aw, ah) = ui.attach_hit_box();
        assert!(aw / theme::SCALE >= 48.0 && ah / theme::SCALE >= 48.0, "скрепка {aw}×{ah}");
        assert!(matches!(ui.hit(ax + 4.0, ay + 4.0), Some(ThreadHit::Attach)));
        assert!(ax + aw <= send_x, "скрепка пересекает «Отправить»");
        let back_bottom = back_y + theme::dp(48.0);
        assert!(ay >= back_bottom, "скрепка пересекает «назад»");

        let draft_x = ax + aw + theme::dp(12.0);
        let draft_y = 2244.0 - theme::dp(64.0) + theme::dp(12.0);
        assert!(matches!(ui.hit(draft_x + 8.0, draft_y + 8.0), Some(ThreadHit::FocusDraft)));

        let panel_top = (2244.0 - theme::dp(64.0)) as i32;
        let data = &buf[..];
        let mut primary = false;
        let mut tile = false;
        for y in 0..2244 {
            for x in 0..1080 {
                let i = ((y * 1080 + x) * 4) as usize;
                let p = &data[i..i + 4];
                if p == theme::PRIMARY.as_slice() {
                    primary = true;
                }
                if y < panel_top && p == theme::TILE.as_slice() {
                    tile = true;
                }
            }
        }
        assert!(primary, "нет PRIMARY у исходящего пузыря");
        assert!(tile, "нет TILE у входящего пузыря");
    }

    #[test]
    fn scroll_finger_down_decreases() {
        let now = DEMO_NOW_MS;
        let mut msgs = Vec::new();
        for i in 0..40 {
            msgs.push(msg(i, "Привет, это длинная строка сообщения", i % 2 == 0, now - (40 - i) * 60_000));
        }
        let mut ui = ThreadUi::from_messages("+996555111222", "t", &msgs, now);
        let mut gfx = n9_gfx::Gfx::new().expect("gfx");
        let _buf = crate::pen::render_cpu(&mut gfx, 1080, 2244, |p| ui.draw(p));
        let before = ui.scroll();
        assert!(before > 10.0, "scroll max {before}");
        ui.scroll_by(30.0);
        assert!(ui.scroll() < before);
        let keep = ui.scroll();
        ui.replace_messages(&msgs[..10], now);
        assert_eq!(ui.scroll(), keep);
        assert_eq!(ui.draft_text(), "");
        assert_eq!(ui.focus(), Focus::Draft);
    }

    #[test]
    fn segment_counter_strings() {
        assert_eq!(segment_hint(""), None);
        assert_eq!(segment_hint("Привет").as_deref(), Some("1 SMS · юникод"));
        assert_eq!(segment_hint("Hello").as_deref(), Some("1 SMS"));
        assert_eq!(segment_hint(crate::model::demo::LONG_RU).as_deref(), Some("3 SMS · юникод"));
        assert_eq!(segment_hint(&"а".repeat(70)).as_deref(), Some("1 SMS · юникод"));
        assert_eq!(segment_hint(&"а".repeat(135)).as_deref(), Some("3 SMS · юникод"));
        assert_eq!(segment_hint(&"A".repeat(161)).as_deref(), Some("2 SMS"));
        assert_eq!(counter_band(""), 0.0);
        assert!(counter_band("Привет") > 0.0);
    }

    #[test]
    fn outgoing_status_labels() {
        let now = DEMO_NOW_MS;
        let mut pending = msg(1, "а", true, now);
        pending.status = "pending".into();
        let mut failed = msg(2, "б", true, now);
        failed.status = "failed".into();
        let mut sent = msg(3, "в", true, now);
        sent.status = "sent".into();
        let mut incoming = msg(4, "г", false, now);
        incoming.status = "received".into();
        let mut delivered = msg(5, "д", true, now);
        delivered.status = "delivered".into();
        let mut undelivered = msg(6, "е", true, now);
        undelivered.status = "undelivered".into();
        let rows = rows_from(&[pending, failed, sent, incoming, delivered, undelivered], now);
        assert_eq!(rows[0].mark.as_ref().map(|m| m.label), Some("отправляется"));
        assert_eq!(rows[0].mark.as_ref().map(|m| m.color), Some(theme::TEXT_DIM));
        assert_eq!(rows[1].mark.as_ref().map(|m| m.label), Some("не отправлено"));
        assert_eq!(rows[1].mark.as_ref().map(|m| m.color), Some(theme::ERROR));
        assert_eq!(rows[2].mark.as_ref().map(|m| m.label), Some("отправлено"));
        assert_eq!(rows[2].mark.as_ref().map(|m| m.color), Some(theme::TEXT_DIM));
        assert!(rows[3].mark.is_none());
        assert_eq!(rows[4].mark.as_ref().map(|m| m.label), Some("доставлено"));
        assert_eq!(rows[4].mark.as_ref().map(|m| m.color), Some(theme::TEXT_DIM));
        assert_eq!(rows[5].mark.as_ref().map(|m| m.label), Some("не доставлено"));
        assert_eq!(rows[5].mark.as_ref().map(|m| m.color), Some(theme::ERROR));
    }

    #[test]
    fn demo_mms_chips_and_empty_still_blocked() {
        let mut ui = ThreadUi::demo_mms();
        assert!(!ui.can_send());
        let chips: Vec<String> = ui
            .rows
            .iter()
            .filter_map(|r| r.part.as_ref().map(|p| part_caption(&p.mime, &p.name)))
            .collect();
        assert_eq!(chips, vec!["изображение · фото.png".to_string(), "файл · отчёт.pdf".to_string()]);
        assert_eq!(part_caption("image/jpeg", "a.jpg"), "изображение · a.jpg");
        assert_eq!(part_caption("text/plain", "a.txt"), "файл · a.txt");
        let marks: Vec<&str> = ui.rows.iter().filter_map(|r| r.mark.as_ref().map(|m| m.label)).collect();
        assert_eq!(marks, vec!["доставлено", "не отправлено"]);
        assert!(ui.rows.iter().any(|r| !r.outgoing && r.body == crate::model::demo::LONG_RU && !r.body.contains('…')));
        let mut gfx = n9_gfx::Gfx::new().expect("gfx");
        let _buf = crate::pen::render_cpu(&mut gfx, 1080, 2340, |fonts| {
            let px = theme::dp(15.0);
            let inner = (1080.0 * 0.75 - theme::dp(10.0) * 2.0).max(8.0);
            let lines = wrap_text(fonts, crate::model::demo::LONG_RU, px, inner);
            assert!(lines.len() >= 3, "строк {}", lines.len());
            assert!(lines.iter().all(|l| !l.contains('…')));
            ui.draw(fonts);
        });
    }

    #[test]
    fn long_cyrillic_wraps_inside_bubble() {
        let mut gfx = n9_gfx::Gfx::new().expect("gfx");
        let _buf = crate::pen::render_cpu(&mut gfx, 1080, 2244, |fonts| {
            let px = theme::dp(15.0);
            let inner = (1080.0 * 0.75 - theme::dp(10.0) * 2.0).max(8.0);
            let long = crate::model::demo::LONG_RU;
            let lines = wrap_text(fonts, long, px, inner);
            assert!(lines.len() >= 3, "строк {}", lines.len());
            assert!(lines.iter().all(|l| !l.contains('…')));
            for word in long.split_whitespace() {
                assert!(
                    lines.iter().any(|l| l.split_whitespace().any(|w| w == word)),
                    "слово обрезано: {word}"
                );
            }
            let word = "а".repeat(80);
            let parts = wrap_text(fonts, &word, px, inner);
            assert!(parts.len() > 1, "длинное слово в одну строку");
            assert_eq!(parts.concat(), word);
            assert!(parts.iter().all(|l| !l.contains('…') && fonts.width(l, px, false) <= inner + 0.5));
        });
    }
}
