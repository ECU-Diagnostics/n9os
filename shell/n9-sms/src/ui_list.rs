//! Список бесед в духе Google Messages. Координаты — физические пиксели.
use crate::pen::{Pen, ICON_EDIT, ICON_PERSON};
use crate::model::Conversation;
use crate::theme;
use crate::timefmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListHit {
    Open(String),
    Compose,
    /// Кнопка «USSD» в шапке. Не пересекает квадрат Compose и строки.
    Ussd,
}

struct Row {
    peer: String,
    title: String,
    body: String,
    ts_ms: i64,
    unread: u32,
    outgoing: bool,
    blocked: bool,
}

pub struct ListUi {
    rows: Vec<Row>,
    now_ms: i64,
    scroll: f32,
    canvas_w: f32,
    canvas_h: f32,
    /// Ошибка модема под шапкой. Пусто — высота шапки как раньше, хиты строк не сдвигаются.
    banner: String,
}

fn header_h() -> f32 {
    theme::dp(64.0)
}

fn row_h() -> f32 {
    theme::dp(76.0)
}

fn pad() -> f32 {
    theme::dp(16.0)
}

/// Квадрат «новая беседа»: сторона 48 dp, справа в шапке.
fn compose_square(canvas_w: f32) -> (f32, f32, f32) {
    let side = theme::dp(48.0);
    let x = canvas_w - pad() - side;
    let y = (header_h() - side) / 2.0;
    (x, y, side)
}

fn in_square(x: f32, y: f32, rx: f32, ry: f32, side: f32) -> bool {
    x >= rx && y >= ry && x <= rx + side && y <= ry + side
}

fn in_rect(x: f32, y: f32, rx: f32, ry: f32, rw: f32, rh: f32) -> bool {
    x >= rx && y >= ry && x <= rx + rw && y <= ry + rh
}

/// «USSD» слева от карандаша, целиком внутри шапки (низ выше первой строки).
/// При ширине 1080: x=728, y=22, 176×132, центр (816, 88).
fn ussd_rect(canvas_w: f32) -> (f32, f32, f32, f32) {
    let (bx, _, _) = compose_square(canvas_w);
    let bw = theme::dp(64.0);
    let bh = theme::dp(48.0);
    let x = bx - theme::dp(8.0) - bw;
    let y = (header_h() - bh) / 2.0;
    (x, y, bw, bh)
}

/// Есть ли в названии буква (иначе это номер без имени: в аватаре значок person).
fn has_name(title: &str) -> bool {
    title.chars().any(|c| c.is_alphabetic())
}

/// Первая буква названия; номер без имени — «#».
fn initial(title: &str) -> String {
    for c in title.chars() {
        if c.is_alphabetic() {
            return c.to_uppercase().next().unwrap_or(c).to_string();
        }
        if c.is_numeric() {
            return "#".into();
        }
    }
    "#".into()
}

fn one_line(s: &str) -> String {
    let mut out = String::new();
    let mut spaced = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !spaced && !out.is_empty() {
                out.push(' ');
                spaced = true;
            }
        } else {
            spaced = false;
            out.push(c);
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn preview_of(row: &Row) -> String {
    let body = one_line(&row.body);
    if row.outgoing && !body.is_empty() {
        format!("Вы: {body}")
    } else {
        body
    }
}

fn digits_of(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Оба номера длинные — хвост из 9 цифр. Иначе равные непустые цифры, либо та же строка.
fn peers_match(peer: &str, other: &str) -> bool {
    if peer == other {
        return true;
    }
    let a = digits_of(peer);
    let b = digits_of(other);
    if a.len() >= 9 && b.len() >= 9 {
        a[a.len() - 9..] == b[b.len() - 9..]
    } else {
        !a.is_empty() && a == b
    }
}

fn peer_hash(peer: &str) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for b in peer.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn mix(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let ch = |u: u8, v: u8| -> u8 {
        (f32::from(u) + (f32::from(v) - f32::from(u)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [ch(a[0], b[0]), ch(a[1], b[1]), ch(a[2], b[2]), 255]
}

/// Заливка только из ACTIVE, PRIMARY, TILE, SURFACE — без белого ON_PRIMARY.
/// Инициал всегда TEXT: на PRIMARY это читаемо, белый на PRIMARY — нет (~2.5:1).
fn avatar_fill(peer: &str) -> [u8; 4] {
    let palette = [
        theme::ACTIVE,
        theme::TILE,
        theme::PRIMARY,
        mix(theme::TILE, theme::PRIMARY, 0.45),
        mix(theme::ACTIVE, theme::PRIMARY, 0.5),
        mix(theme::SURFACE, theme::ACTIVE, 0.72),
    ];
    palette[(peer_hash(peer) as usize) % palette.len()]
}

fn text_x() -> f32 {
    pad() + theme::dp(40.0) + pad()
}

fn badge_size(count: u32) -> (f32, f32) {
    let h = theme::dp(22.0);
    let w = if count > 99 {
        theme::dp(42.0)
    } else if count >= 10 {
        theme::dp(32.0)
    } else {
        h
    };
    (w, h)
}

fn unread_text(count: u32) -> String {
    if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    }
}

/// Правый край превью: у непрочитанных место под бейдж, иначе отступ от края экрана.
fn preview_right(w: f32, unread: u32) -> f32 {
    let edge = w - pad();
    if unread == 0 {
        edge
    } else {
        let (bw, _) = badge_size(unread);
        edge - bw - theme::dp(8.0)
    }
}

fn text_top(p: &Pen, cy: f32, px: f32) -> f32 {
    cy - p.line_h(px) / 2.0
}

impl ListUi {
    pub fn new(convs: &[Conversation], now_ms: i64) -> Self {
        let rows = convs
            .iter()
            .map(|c| Row {
                peer: c.peer.clone(),
                title: c.title.clone(),
                body: c.last_body.clone(),
                ts_ms: c.last_ts_ms,
                unread: c.unread,
                outgoing: c.last_outgoing,
                blocked: false,
            })
            .collect();
        Self {
            rows,
            now_ms,
            scroll: 0.0,
            canvas_w: theme::PHYS_W,
            canvas_h: theme::PHYS_H,
            banner: String::new(),
        }
    }

    pub fn set_banner(&mut self, text: &str) {
        self.banner = text.to_string();
        self.set_scroll(self.scroll);
    }

    fn top_h(&self) -> f32 {
        header_h() + if self.banner.is_empty() { 0.0 } else { theme::dp(32.0) }
    }

    pub fn draw(&mut self, p: &mut Pen) {
        let (w, h) = p.size();
        self.canvas_w = w;
        self.canvas_h = h;
        self.set_scroll(self.scroll);

        p.clear(theme::BG);

        let header = header_h();
        let top = self.top_h();
        p.clip(0.0, top, w, h - top);
        paint_rows(p, &self.rows, self.scroll, self.now_ms, w, h, top);
        p.unclip();

        p.rect(0.0, 0.0, w, top, theme::BG);
        paint_header(p, w);
        if !self.banner.is_empty() {
            let px = theme::dp(13.0);
            let strip = (top - header).max(0.0);
            p.clip(0.0, header, w, strip);
            let max_w = (w - pad() * 2.0).max(1.0);
            let text = p.fit(&self.banner, px, max_w, false);
            p.draw(pad(), header + theme::dp(6.0), &text, px, theme::ERROR, false);
            p.unclip();
        }

        if self.rows.is_empty() {
            paint_empty(p, w, h, top);
        }
    }

    /// Чёрный список. Совпадение — последние 9 цифр, если у обоих их не меньше.
    pub fn set_blocked(&mut self, peers: &[String]) {
        for row in &mut self.rows {
            row.blocked = peers.iter().any(|p| peers_match(&row.peer, p));
        }
    }

    pub fn row_is_blocked(&self, peer: &str) -> bool {
        self.rows.iter().any(|row| row.blocked && peers_match(&row.peer, peer))
    }

    /// ПКМ или долгое нажатие по строке: peer. Мимо строки — None.
    pub fn secondary(&mut self, x: f32, y: f32) -> Option<String> {
        if x < 0.0 || x >= self.canvas_w {
            return None;
        }
        let idx = self.row_index_at(y)?;
        Some(self.rows[idx].peer.clone())
    }

    /// x, y — физические пиксели в системе последнего draw (до draw — 1080×2244).
    pub fn hit(&self, x: f32, y: f32) -> Option<ListHit> {
        let (bx, by, side) = compose_square(self.canvas_w);
        if in_square(x, y, bx, by, side) {
            return Some(ListHit::Compose);
        }
        let (ux, uy, uw, uh) = ussd_rect(self.canvas_w);
        if in_rect(x, y, ux, uy, uw, uh) {
            return Some(ListHit::Ussd);
        }
        let idx = self.row_index_at(y)?;
        Some(ListHit::Open(self.rows[idx].peer.clone()))
    }

    /// dy > 0: палец вниз, контент следует за пальцем (scroll уменьшается). Кламп 0..=max.
    pub fn scroll_by(&mut self, dy_px: f32) {
        self.set_scroll(self.scroll - dy_px);
    }

    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    pub fn set_scroll(&mut self, v: f32) {
        self.scroll = v.clamp(0.0, self.max_scroll());
    }

    /// max(0, rows * row_h − (H − header)).
    fn max_scroll(&self) -> f32 {
        let view = (self.canvas_h - self.top_h()).max(0.0);
        let content = self.rows.len() as f32 * row_h();
        (content - view).max(0.0)
    }

    fn row_index_at(&self, y: f32) -> Option<usize> {
        let header = self.top_h();
        if y < header {
            return None;
        }
        let rh = row_h();
        if rh <= 0.0 {
            return None;
        }
        let rel = y - header + self.scroll;
        if rel < 0.0 {
            return None;
        }
        let idx = (rel / rh) as usize;
        if idx < self.rows.len() {
            Some(idx)
        } else {
            None
        }
    }
}

fn paint_rows(p: &mut Pen, rows: &[Row], scroll: f32, now: i64, w: f32, h: f32, header: f32) {
    let rh = row_h();
    for (i, row) in rows.iter().enumerate() {
        let y = header - scroll + i as f32 * rh;
        if y + rh <= header || y >= h {
            continue;
        }
        paint_row(p, row, y, now, w);
    }
}

fn paint_row(p: &mut Pen, row: &Row, y: f32, now: i64, w: f32) {
    let rh = row_h();
    let d = theme::dp(40.0);
    let r = d * 0.5;
    let cx = pad() + r;
    let cy = y + rh * 0.5;
    p.circle(cx, cy, r, avatar_fill(&row.peer));

    if has_name(&row.title) {
        let ipx = theme::dp(16.0);
        let letter = initial(&row.title);
        let iw = p.width(&letter, ipx, true);
        let iy = text_top(p, cy, ipx);
        p.draw(cx - iw * 0.5, iy, &letter, ipx, theme::TEXT, true);
    } else {
        p.icon(ICON_PERSON, cx, cy, theme::dp(24.0), theme::TEXT);
    }

    let text_x = text_x();
    let title_px = theme::dp(16.0);
    let prev_px = theme::dp(14.0);
    let time_px = theme::dp(12.0);
    let title_h = p.line_h(title_px);
    let prev_h = p.line_h(prev_px);
    let gap = theme::dp(1.0);
    let status_px = theme::dp(12.0);
    let status_h = if row.blocked { p.line_h(status_px) } else { 0.0 };
    let mid_gap = if row.blocked { gap } else { 0.0 };
    let block = title_h + gap + status_h + mid_gap + prev_h;
    let title_y = y + (rh - block) * 0.5;
    let status_y = title_y + title_h + gap;
    let prev_y = status_y + status_h + mid_gap;
    let unread = row.unread > 0;

    let time = timefmt::list_time(row.ts_ms, now);
    let time_w = p.width(&time, time_px, false);
    let time_x = w - pad() - time_w;
    let time_y = title_y + (title_h - p.line_h(time_px)) * 0.5;
    let time_color = if unread { theme::TEXT } else { theme::TEXT_DIM };

    let title_max = (time_x - theme::dp(12.0) - text_x).max(0.0);
    if title_max > 0.0 {
        let title = p.fit(&one_line(&row.title), title_px, title_max, unread);
        p.draw(text_x, title_y, &title, title_px, theme::TEXT, unread);
    }
    if row.blocked {
        let status_max = (w - pad() - text_x).max(0.0);
        if status_max > 0.0 {
            let label = p.fit("заблокирован", status_px, status_max, false);
            p.draw(text_x, status_y, &label, status_px, TEXT2, false);
        }
    }
    let prev_max = (preview_right(w, row.unread) - text_x).max(0.0);
    if prev_max > 0.0 {
        let prev = p.fit(&preview_of(row), prev_px, prev_max, false);
        let prev_color = if unread { theme::TEXT } else { theme::TEXT_DIM };
        p.draw(text_x, prev_y, &prev, prev_px, prev_color, false);
    }
    p.draw(time_x, time_y, &time, time_px, time_color, false);
    if unread {
        paint_badge(p, row.unread, w - pad(), prev_y, prev_h);
    }
}

fn paint_badge(p: &mut Pen, count: u32, right: f32, prev_y: f32, prev_h: f32) {
    let (bw, bh) = badge_size(count);
    let x = right - bw;
    let y = prev_y + (prev_h - bh) * 0.5;
    p.round(x, y, bw, bh, bh * 0.5, theme::PRIMARY);
    let label = unread_text(count);
    let px = theme::dp(12.0);
    let max_w = (bw - theme::dp(4.0)).max(0.0);
    let label = if max_w > 0.0 { p.fit(&label, px, max_w, true) } else { label };
    let tw = p.width(&label, px, true);
    let tx = x + (bw - tw) * 0.5;
    let ty = y + (bh - p.line_h(px)) * 0.5;
    p.draw(tx, ty, &label, px, theme::TEXT, true);
}

fn paint_header(p: &mut Pen, w: f32) {
    let header = header_h();
    let (ux, uy, uw, uh) = ussd_rect(w);
    let px = theme::dp(22.0);
    let max_w = (ux - theme::dp(8.0) - pad()).max(0.0);
    let title = p.fit("Сообщения", px, max_w, true);
    let title_y = text_top(p, header * 0.5, px);
    p.draw(pad(), title_y, &title, px, theme::TEXT, true);

    p.round(ux, uy, uw, uh, uh * 0.5, theme::ACTIVE);
    let lpx = theme::dp(14.0);
    let inset = theme::dp(8.0);
    let label_max = (uw - inset * 2.0).max(0.0);
    if label_max > 0.0 {
        let label = p.fit("USSD", lpx, label_max, true);
        let tw = p.width(&label, lpx, true);
        let tx = ux + (uw - tw) * 0.5;
        let ty = uy + (uh - p.line_h(lpx)) * 0.5;
        p.draw(tx, ty, &label, lpx, theme::ON_ACTIVE, true);
    }

    let (bx, by, side) = compose_square(w);
    let cx = bx + side * 0.5;
    let cy = by + side * 0.5;
    p.circle(cx, cy, side * 0.5, theme::TILE);
    p.icon(ICON_EDIT, cx, cy, theme::dp(24.0), theme::PRIMARY);

    p.rect(0.0, header, w, 1.0, theme::SURFACE);
}

/// Серый вторичный (#4d5c65). В этой палитре это TEXT_DIM — тот же тон, что TEXT2 звонилки.
const TEXT2: [u8; 4] = theme::TEXT_DIM;

fn paint_empty(p: &mut Pen, w: f32, h: f32, top: f32) {
    let px = theme::dp(16.0);
    let max_w = (w - pad() * 2.0).max(0.0);
    let text = p.fit("Нет сообщений", px, max_w, false);
    let tw = p.width(&text, px, false);
    let x = (w - tw) * 0.5;
    let y = top + (h - top - p.line_h(px)).max(0.0) * 0.5;
    p.draw(x, y, &text, px, theme::TEXT_DIM, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use n9_gfx::Gfx;
    use crate::model::Conversation;
    use crate::theme;
    use crate::timefmt;

    fn conv(peer: &str, title: &str, body: &str, unread: u32, outgoing: bool, ts: i64) -> Conversation {
        Conversation {
            peer: peer.into(),
            title: title.into(),
            last_body: body.into(),
            last_ts_ms: ts,
            unread,
            last_outgoing: outgoing,
        }
    }

    fn button(w: f32) -> (f32, f32, f32) {
        let side = theme::dp(48.0);
        let x = w - theme::dp(16.0) - side;
        let y = (theme::dp(64.0) - side) / 2.0;
        (x, y, side)
    }

    #[test]
    fn draw_hits_compose_row_and_header() {
        let now = timefmt::DEMO_NOW_MS;
        let convs = [
            conv("+996555111222", "+996 555 111 222", "Добрый день", 2, false, now - 60_000),
            conv("+996700444555", "+996 700 444 555", "Ок", 0, true, now - 3_600_000),
        ];
        let mut ui = ListUi::new(&convs, now);
        let (bx, by, side) = button(1080.0);
        assert_eq!(ui.hit(bx + side * 0.5, by + side * 0.5), Some(ListHit::Compose));
        assert_eq!(ui.hit(theme::dp(16.0), theme::dp(32.0)), None);

        let mut gfx = Gfx::new().expect("gfx");
        let buf = crate::pen::render_cpu(&mut gfx, 1080, 2244, |p| ui.draw(p));
        assert!(buf.starts_with(&theme::BG));

        assert_eq!(ui.hit(bx + side * 0.5, by + side * 0.5), Some(ListHit::Compose));
        assert_eq!(ui.hit(bx, by), Some(ListHit::Compose));
        assert_eq!(ui.hit(theme::dp(16.0), by + side * 0.5), None);

        let header = theme::dp(64.0);
        let rh = theme::dp(76.0);
        let y0 = header + rh * 0.5;
        assert_eq!(ui.hit(0.0, y0), Some(ListHit::Open("+996555111222".into())));
        assert_eq!(ui.hit(1079.0, y0), Some(ListHit::Open("+996555111222".into())));
        let y1 = header + rh * 1.5;
        assert_eq!(ui.hit(40.0, y1), Some(ListHit::Open("+996700444555".into())));
        assert_eq!(ui.hit(40.0, header + rh * 2.0 + 1.0), None);
        assert_eq!(ui.hit(10.0, header - 1.0), None);

        let mut empty = ListUi::new(&[], now);
        crate::pen::render_cpu(&mut gfx, 1080, 2244, |p| empty.draw(p));
        assert_eq!(empty.hit(bx + side * 0.5, by + side * 0.5), Some(ListHit::Compose));
        assert_eq!(empty.hit(40.0, y0), None);

        crate::pen::render_cpu(&mut gfx, 800, 600, |p| ui.draw(p));
        let (nx, ny, ns) = button(800.0);
        assert_eq!(ui.hit(nx + ns * 0.5, ny + ns * 0.5), Some(ListHit::Compose));
        assert_eq!(ui.hit(bx + side * 0.5, by + side * 0.5), None);
    }

    #[test]
    fn scroll_reaches_last_row_and_clamps() {
        let now = timefmt::DEMO_NOW_MS;
        let convs: Vec<Conversation> = (0i32..16)
            .map(|i| {
                conv(
                    &format!("+996555{:06}", 111_222 + i),
                    &format!("+996 555 {i:04}"),
                    "Текст",
                    if i % 2 == 0 { 1 } else { 0 },
                    i % 3 == 0,
                    now - i64::from(i) * 60_000,
                )
            })
            .collect();
        let last = convs.last().expect("row").peer.clone();
        let mut ui = ListUi::new(&convs, now);
        let header = theme::dp(64.0);
        let rh = theme::dp(76.0);
        let h = 2244.0;
        let bottom = h - rh * 0.5;
        match ui.hit(10.0, bottom) {
            Some(ListHit::Open(p)) => assert_ne!(p, last),
            other => panic!("ожидалась верхняя строка, {other:?}"),
        }

        ui.scroll_by(-1.0e6);
        let max = (convs.len() as f32 * rh - (h - header)).max(0.0);
        assert!(max > 0.0);
        assert_eq!(ui.scroll(), max);
        assert_eq!(ui.hit(10.0, bottom), Some(ListHit::Open(last)));
        ui.scroll_by(-1.0e6);
        assert_eq!(ui.scroll(), max);
        ui.set_scroll(max + 80.0);
        assert_eq!(ui.scroll(), max);
        ui.scroll_by(1.0e6);
        assert_eq!(ui.scroll(), 0.0);
        ui.set_scroll(-20.0);
        assert_eq!(ui.scroll(), 0.0);
        let y0 = header + rh * 0.5;
        assert_eq!(ui.hit(3.0, y0), Some(ListHit::Open("+996555111222".into())));
    }

    #[test]
    fn ussd_hit_is_left_of_compose_and_above_rows() {
        let now = timefmt::DEMO_NOW_MS;
        let convs = [conv("+996555111222", "Анна", "Добрый день", 1, false, now - 60_000)];
        let mut ui = ListUi::new(&convs, now);
        let (bx, by, side) = button(1080.0);
        let (ux, uy, uw, uh) = ussd_rect(1080.0);
        assert!(ux + uw < bx, "USSD задевает карандаш");
        assert!(uy + uh < theme::dp(64.0), "USSD задевает первую строку");
        assert_eq!(ui.hit(ux + uw * 0.5, uy + uh * 0.5), Some(ListHit::Ussd));
        assert_eq!(ui.hit(ux, uy), Some(ListHit::Ussd));
        assert_eq!(ui.hit(ux + uw, uy + uh), Some(ListHit::Ussd));
        assert_eq!(ui.hit(ux + uw + 1.0, uy + uh * 0.5), None);
        assert_eq!(ui.hit(bx + side * 0.5, by + side * 0.5), Some(ListHit::Compose));
        assert_eq!(ui.hit(bx, by), Some(ListHit::Compose));
        assert_eq!(ui.hit(theme::dp(16.0), theme::dp(32.0)), None);
        assert_eq!(ui.hit(10.0, theme::dp(64.0) - 1.0), None);

        let header = theme::dp(64.0);
        let rh = theme::dp(76.0);
        let y0 = header + rh * 0.5;
        assert_eq!(ui.hit(ux + uw * 0.5, y0), Some(ListHit::Open("+996555111222".into())));
        assert_eq!(ui.hit(0.0, y0), Some(ListHit::Open("+996555111222".into())));

        ui.scroll_by(-500.0);
        assert_eq!(ui.hit(ux + uw * 0.5, uy + uh * 0.5), Some(ListHit::Ussd));

        let mut gfx = Gfx::new().expect("gfx");
        crate::pen::render_cpu(&mut gfx, 800, 600, |p| ui.draw(p));
        let (nx, ny, ns) = button(800.0);
        let (ux8, uy8, uw8, uh8) = ussd_rect(800.0);
        assert!(ux8 + uw8 < nx);
        assert_eq!(ui.hit(nx + ns * 0.5, ny + ns * 0.5), Some(ListHit::Compose));
        assert_eq!(ui.hit(ux8 + uw8 * 0.5, uy8 + uh8 * 0.5), Some(ListHit::Ussd));
        assert_eq!(ui.hit(bx + side * 0.5, by + side * 0.5), None);
    }

    #[test]
    fn avatar_fill_keeps_text_readable() {
        let mut seen = [false; 6];
        for i in 0..240 {
            let fill = avatar_fill(&format!("peer-{i}"));
            seen[(peer_hash(&format!("peer-{i}")) as usize) % 6] = true;
            assert!(contrast(fill, theme::TEXT) >= 4.5, "fill {fill:?}");
            assert!(contrast(fill, theme::TEXT) > contrast(fill, theme::ON_PRIMARY));
            assert!(in_light_palette(fill), "fill {fill:?} вне ACTIVE/PRIMARY/TILE/SURFACE");
        }
        assert!(seen.iter().all(|&s| s));
        assert!(contrast(theme::PRIMARY, theme::TEXT) >= 4.5);
        assert!(contrast(theme::PRIMARY, theme::ON_PRIMARY) < 3.0);
    }

    #[test]
    fn unread_badge_reserves_preview_width() {
        let full = preview_right(1080.0, 0);
        let one = preview_right(1080.0, 1);
        let ten = preview_right(1080.0, 10);
        let many = preview_right(1080.0, 120);
        assert!(many < ten && ten < one && one < full);
        assert_eq!(full, 1080.0 - pad());
        let (w1, h1) = badge_size(1);
        assert_eq!(w1, h1);
        assert!(badge_size(12).0 > w1);
        assert_eq!(unread_text(120), "99+");
        assert_eq!(unread_text(7), "7");
    }

    #[test]
    fn empty_list_and_long_cyrillic_preview() {
        let now = timefmt::DEMO_NOW_MS;
        let mut gfx = Gfx::new().expect("gfx");
        let mut empty = ListUi::new(&[], now);
        let buf = crate::pen::render_cpu(&mut gfx, 1080, 2244, |p| empty.draw(p));
        let header = theme::dp(64.0) as usize;
        assert!(
            body_has_ink(&buf, 1080, header + 2),
            "пустой список: нет надписи «Нет сообщений»"
        );

        let long = "ОченьДлинноеПревьюНаКириллицеБезПробеловКотороеНеДолжноВылезатьЗаКрайЭкрана".repeat(6);
        let mut ui = ListUi::new(&[conv("1", "Анна", &long, 0, false, now - 5_000)], now);
        let buf = crate::pen::render_cpu(&mut gfx, 1080, 2244, |p| {
            let max_w = (preview_right(1080.0, 0) - text_x()).max(0.0);
            assert!(max_w < 1080.0 - pad());
            let fitted = p.fit(&long, theme::dp(14.0), max_w, false);
            assert!(fitted.contains('\u{2026}'), "{fitted}");
            assert!(p.width(&fitted, theme::dp(14.0), false) <= max_w + 0.5);
            assert!(p.width(&long, theme::dp(14.0), false) > max_w);
            ui.draw(p);
        });
        assert!(column_is_bg(&buf, 1080, 1079, header + 2));
    }

    #[test]
    fn empty_has_no_open_secondary_returns_mama_and_block_flag() {
        let now = timefmt::DEMO_NOW_MS;
        let header = theme::dp(64.0);
        let rh = theme::dp(76.0);
        let y0 = header + rh * 0.5;
        let (bx, by, side) = button(1080.0);

        let mut empty = ListUi::new(&[], now);
        assert!(empty.hit(40.0, y0).is_none());
        assert!(empty.secondary(40.0, y0).is_none());
        assert_eq!(empty.hit(bx + side * 0.5, by + side * 0.5), Some(ListHit::Compose));
        let (ux, uy, uw, uh) = ussd_rect(1080.0);
        assert_eq!(empty.hit(ux + uw * 0.5, uy + uh * 0.5), Some(ListHit::Ussd));

        let mut store = crate::store::Store::open_memory().expect("db");
        store.seed_demo().expect("demo");
        let convs = store.conversations().expect("convs");
        assert_eq!(convs[0].peer, crate::model::demo::PEER_MAMA);
        assert_eq!(convs[0].peer, "+996555111222");
        let mut ui = ListUi::new(&convs, now);
        assert_eq!(ui.secondary(40.0, y0).as_deref(), Some("+996555111222"));
        assert_eq!(ui.hit(40.0, y0), Some(ListHit::Open("+996555111222".into())));
        assert!(ui.secondary(bx + side * 0.5, by + side * 0.5).is_none());
        assert!(ui.secondary(ux + uw * 0.5, uy + uh * 0.5).is_none());
        assert!(ui.secondary(40.0, header - 1.0).is_none());
        assert!(ui.secondary(40.0, header + rh * convs.len() as f32 + 2.0).is_none());
        assert!(!ui.row_is_blocked("+996555111222"));

        ui.set_blocked(&["+996555111222".into()]);
        assert!(ui.row_is_blocked("+996555111222"));
        assert!(ui.row_is_blocked("0555111222"));
        assert!(!ui.row_is_blocked("+996700444555"));
        let row = ui.rows.iter().find(|r| r.peer == "+996555111222").expect("мама");
        assert!(row.blocked);
        assert_eq!(row.body, "Хорошо, зайду после работы");
        assert_eq!(preview_of(row), "Вы: Хорошо, зайду после работы");
        assert_eq!(ui.hit(40.0, y0), Some(ListHit::Open("+996555111222".into())));

        ui.set_blocked(&[]);
        assert!(!ui.row_is_blocked("+996555111222"));
        ui.set_blocked(&["+996 555 111 222".into()]);
        assert!(ui.row_is_blocked("+996555111222"));
        assert!(!peers_match("+996555111222", "+996700444555"));
        assert!(!peers_match("111", "0111"));
        assert!(peers_match("111", "111"));

        let mut gfx = Gfx::new().expect("gfx");
        crate::pen::render_cpu(&mut gfx, 1080, 2340, |p| ui.draw(p));
        assert!(ui.row_is_blocked("+996555111222"));
        assert_eq!(ui.secondary(40.0, y0).as_deref(), Some("+996555111222"));
    }

    #[test]
    fn modem_banner_does_not_cover_first_row() {
        let now = timefmt::DEMO_NOW_MS;
        let peer = "+996555111222";
        let mut ui = ListUi::new(
            &[conv(peer, "Мама", "Купи хлеб, пожалуйста", 1, false, now - 60_000)],
            now,
        );
        let header = theme::dp(64.0);
        let in_strip = header + theme::dp(16.0);
        assert_eq!(ui.hit(20.0, in_strip), Some(ListHit::Open(peer.into())));
        ui.set_banner("");
        assert_eq!(ui.hit(20.0, in_strip), Some(ListHit::Open(peer.into())));
        assert_eq!(ui.secondary(20.0, in_strip).as_deref(), Some(peer));
        ui.set_banner("модем недоступен");
        assert!(ui.hit(20.0, in_strip).is_none(), "баннер не должен попадать в первую строку");
        assert!(ui.secondary(20.0, in_strip).is_none());
        let y = header + theme::dp(32.0) + theme::dp(76.0) * 0.5;
        assert_eq!(ui.hit(20.0, y), Some(ListHit::Open(peer.into())));
        assert_eq!(ui.secondary(20.0, y).as_deref(), Some(peer));

        let mut gfx = Gfx::new().expect("gfx");
        ui.set_banner(&"модем недоступен: ".repeat(40));
        let buf = crate::pen::render_cpu(&mut gfx, 1080, 2340, |p| ui.draw(p));
        assert!(column_is_bg(&buf, 1080, 1079, header as usize + 2));
    }

    fn rel_luma(c: [u8; 4]) -> f32 {
        fn ch(v: u8) -> f32 {
            let s = f32::from(v) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
    }

    fn contrast(a: [u8; 4], b: [u8; 4]) -> f32 {
        let (l1, l2) = (rel_luma(a), rel_luma(b));
        let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn in_light_palette(c: [u8; 4]) -> bool {
        let cols = [theme::ACTIVE, theme::PRIMARY, theme::TILE, theme::SURFACE];
        c[3] == 255
            && (0..3).all(|i| {
                let lo = cols.iter().map(|x| x[i]).min().unwrap();
                let hi = cols.iter().map(|x| x[i]).max().unwrap();
                c[i] >= lo && c[i] <= hi
            })
    }

    fn body_has_ink(buf: &[u8], w: usize, y0: usize) -> bool {
        let h = buf.len() / (w * 4);
        for y in y0..h {
            for x in 0..w {
                if px(buf, w, x, y) != theme::BG {
                    return true;
                }
            }
        }
        false
    }

    fn column_is_bg(buf: &[u8], w: usize, x: usize, y0: usize) -> bool {
        let h = buf.len() / (w * 4);
        (y0..h).all(|y| px(buf, w, x, y) == theme::BG)
    }

    fn px(buf: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * w + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }
}
