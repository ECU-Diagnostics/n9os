//! Раздел «Батарея»: процент, статус, график истории, флаг экономии.
//! Яркость не меняем (это n9-powerd). Suspend не вызываем, `power.toml` не пишем.
use crate::nav::Effect;
use crate::theme;
use crate::upower::{self, BatteryInfo, BatteryStatus};
use crate::widgets::{Canvas, Row, HEADER_H, PAD};
use n9_gfx::{Color, Rect, TextStyle};

const GRAPH_H: f32 = 140.0;
const HERO_H: f32 = 112.0;
const CHART_MAX: usize = 48;
const EMPTY_STATE: &str = "Нет батареи";
const EMPTY_HIST: &str = "Нет истории";

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatView {
    Main,
    Empty,
}

pub struct BatteryPage {
    info: BatteryInfo,
    history: Vec<(f32, f32)>,
    history_error: String,
    powersave: bool,
    live: bool,
    toggle_y0: f32,
    toggle_y1: f32,
    view: BatView,
}

impl BatteryPage {
    pub fn demo() -> Self {
        Self {
            info: BatteryInfo {
                percent: 76.0,
                status: BatteryStatus::Discharging,
                seconds_left: Some(5 * 3600),
                energy_wh: None,
            },
            history: upower::parse_history(&upower::demo_charge_curve()),
            history_error: String::new(),
            powersave: false,
            live: false,
            toggle_y0: 0.0,
            toggle_y1: 0.0,
            view: BatView::Main,
        }
    }

    pub fn live() -> Self {
        let mut page = Self::demo();
        page.live = true;
        page.powersave = upower::load_powersave();
        page.apply_live(upower::read_live());
        page
    }

    /// `"empty"` — нет батареи и нет кривой. Любой другой вид — главный экран с историей.
    pub fn show(&mut self, view: &str) {
        self.view = if view == "empty" { BatView::Empty } else { BatView::Main };
    }

    pub fn title(&self) -> String {
        "Батарея".into()
    }

    pub fn on_back(&mut self) -> bool {
        false
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        if self.view == BatView::Empty {
            return self.draw_empty(c);
        }
        if self.info.percent < 0.0 {
            let mut y = c.empty(0.0, "Батарея не найдена");
            y += 8.0;
            y += self.draw_toggle(c, y);
            return y;
        }
        let percent = percent_text(self.info.percent);
        let state = upower::status_label(self.info.status);
        let left = format_left(self.info.seconds_left);
        let mut y = 0.0;
        y += draw_hero(c, y, &percent, state);
        y += c.kv(y, "Осталось", &left);
        y += 8.0;
        y += c.section(y, "История");
        if self.history.is_empty() {
            y += c.paragraph(y, "Истории пока нет");
        } else {
            y += draw_chart(c, y, &self.history);
        }
        y += 8.0;
        y += self.draw_toggle(c, y);
        y
    }

    fn draw_empty(&mut self, c: &mut Canvas) -> f32 {
        let mut y = 0.0;
        y += draw_hero(c, y, "—", EMPTY_STATE);
        y += c.kv(y, "Осталось", "—");
        y += 8.0;
        y += c.section(y, "История");
        y += draw_chart(c, y, &[]);
        y += draw_caption(c, y, EMPTY_HIST);
        y += 8.0;
        y += self.draw_toggle(c, y);
        y
    }

    pub fn on_press(&mut self, _x: f32, _content_y: f32) -> bool {
        false
    }

    pub fn on_drag(&mut self, _x: f32, _content_y: f32) {}

    pub fn on_release(&mut self) {}

    pub fn on_tap(&mut self, _x: f32, content_y: f32) -> Effect {
        if self.hit_toggle(content_y) {
            self.powersave = !self.powersave;
            if crate::nav::mutations_allowed() {
                let _ = upower::save_powersave(self.powersave);
            }
        }
        Effect::None
    }

    pub fn wants_keyboard(&self) -> bool {
        false
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, _: &str) {}

    pub fn preedit_text(&mut self, _: &str) {}

    pub fn delete_surrounding(&mut self, _: usize, _: usize) {}

    pub fn summary(&self) -> String {
        if self.view == BatView::Empty {
            "—".into()
        } else {
            percent_text(self.info.percent)
        }
    }

    fn plotted(&self) -> &[(f32, f32)] {
        if self.view == BatView::Empty {
            &[]
        } else {
            &self.history
        }
    }

    fn phrases(&self) -> Vec<String> {
        let save = if self.powersave { "Включена" } else { "Выключена" };
        if self.view == BatView::Empty {
            return vec![
                "—".into(),
                EMPTY_STATE.into(),
                "Осталось".into(),
                "—".into(),
                "История".into(),
                EMPTY_HIST.into(),
                "Экономия энергии".into(),
                save.into(),
            ];
        }
        if self.info.percent < 0.0 {
            return vec!["Батарея не найдена".into(), "Экономия энергии".into(), save.into()];
        }
        let mut v = vec![
            percent_text(self.info.percent),
            upower::status_label(self.info.status).to_string(),
            "Осталось".into(),
            format_left(self.info.seconds_left),
            "История".into(),
        ];
        if self.history.is_empty() {
            v.push("Истории пока нет".into());
        }
        v.push("Экономия энергии".into());
        v.push(save.into());
        v
    }

    pub fn refresh(&mut self) {
        if self.live {
            self.apply_live(upower::read_live());
        }
    }

    pub fn history_error(&self) -> &str {
        &self.history_error
    }

    fn apply_live(&mut self, reading: upower::LiveReading) {
        self.info = reading.info;
        self.history = upower::parse_history(&reading.history);
        self.history_error = reading.error;
    }

    fn draw_toggle(&mut self, c: &mut Canvas, y: f32) -> f32 {
        let row = Row {
            icon_bg: theme::GREEN,
            glyph: theme::BATTERY,
            title: "Экономия энергии",
            subtitle: Some(if self.powersave { "Включена" } else { "Выключена" }),
            trailing: None,
            chevron: false,
        };
        let h = c.toggle(y, &row, self.powersave);
        let hit = h.max(48.0);
        self.toggle_y0 = y;
        self.toggle_y1 = y + hit;
        h
    }

    fn hit_toggle(&self, y: f32) -> bool {
        let h = self.toggle_y1 - self.toggle_y0;
        h >= 48.0 && y >= self.toggle_y0 && y < self.toggle_y1
    }
}

fn chrome(rgb: [u8; 3], a: u8) -> Color {
    let rgb = theme::live(rgb);
    Color::rgba(rgb[0], rgb[1], rgb[2], a)
}

fn accent() -> Color {
    // live() не меняет PRIMARY — акцент оставляем константой.
    Color::rgba(theme::PRIMARY[0], theme::PRIMARY[1], theme::PRIMARY[2], 255)
}

fn draw_hero(c: &mut Canvas, y: f32, percent: &str, status: &str) -> f32 {
    let vy = y - c.scroll + HEADER_H;
    if vy + HERO_H > HEADER_H && vy < c.vh {
        let text = chrome(theme::TEXT, 255);
        let big = TextStyle::medium(theme::dp_text(44.0), text);
        let sub = TextStyle::regular(theme::dp_text(16.0), text);
        let max_w = (c.vw - 2.0 * PAD).max(0.0);
        let p = c.cv.ellipsize(percent, &big, max_w);
        let s = c.cv.ellipsize(status, &sub, max_w);
        let px = ((c.vw - c.cv.measure(&p, &big)) * 0.5).max(PAD);
        let sx = ((c.vw - c.cv.measure(&s, &sub)) * 0.5).max(PAD);
        c.cv.text(px, vy + 8.0, &p, &big);
        c.cv.text(sx, vy + 8.0 + big.line_h() + 4.0, &s, &sub);
    }
    HERO_H
}

fn draw_chart(c: &mut Canvas, y: f32, pts: &[(f32, f32)]) -> f32 {
    let vy = y - c.scroll + HEADER_H;
    if vy + GRAPH_H <= HEADER_H || vy >= c.vh {
        return GRAPH_H;
    }
    let w = (c.vw - 2.0 * PAD).max(0.0);
    if w < 1.0 {
        return GRAPH_H;
    }
    let card = Rect::new(PAD, vy, w, GRAPH_H);
    let surface = chrome(theme::SURFACE, 255);
    let axis = chrome(theme::TEXT, 255);
    let track = chrome(theme::TILE_OFF, 255);
    c.cv.rrect(card, 16.0, surface);
    let plot = card.inset(16.0);
    if plot.w > 1.0 && plot.h > 1.0 {
        c.cv.rect(Rect::new(plot.x, plot.bottom() - 2.0, plot.w, 2.0), track);
        c.cv.rect(Rect::new(plot.x, plot.y + plot.h - 2.0, plot.w, 1.5), axis);
        if !pts.is_empty() {
            stroke_series(c, plot, pts, accent());
        }
    }
    c.cv.stroke_rrect(card, 16.0, 1.0, track);
    GRAPH_H
}

fn draw_caption(c: &mut Canvas, y: f32, text: &str) -> f32 {
    let h = 28.0;
    let vy = y - c.scroll + HEADER_H;
    if vy + h > HEADER_H && vy < c.vh {
        let st = TextStyle::regular(theme::dp_text(14.0), chrome(theme::TEXT, 255));
        let max_w = (c.vw - 2.0 * PAD).max(0.0);
        let s = c.cv.ellipsize(text, &st, max_w);
        c.cv.text(PAD, vy + 4.0, &s, &st);
    }
    h
}

fn stroke_series(c: &mut Canvas, plot: Rect, pts: &[(f32, f32)], color: Color) {
    let n = pts.len();
    let map = |nx: f32, ny: f32| {
        let x = plot.x + nx.clamp(0.0, 1.0) * plot.w;
        let y = plot.y + (1.0 - ny.clamp(0.0, 1.0)) * plot.h;
        (x, y)
    };
    if n == 1 {
        let (_, py) = map(pts[0].0, pts[0].1);
        c.cv.line(plot.x, py, plot.right(), py, 2.5, color);
        return;
    }
    let steps = n.min(CHART_MAX);
    let mut prev: Option<(f32, f32)> = None;
    for i in 0..steps {
        let idx = i * (n - 1) / (steps - 1);
        let (px, py) = map(pts[idx].0, pts[idx].1);
        if let Some((x0, y0)) = prev {
            c.cv.line(x0, y0, px, py, 2.5, color);
        }
        prev = Some((px, py));
    }
}

fn percent_text(percent: f32) -> String {
    if percent < 0.0 {
        "Нет данных".into()
    } else {
        format!("{}%", percent.round() as i32)
    }
}

fn format_left(secs: Option<u64>) -> String {
    let Some(s) = secs else { return "—".into() };
    let h = s / 3600;
    let m = (s % 3600) / 60;
    if h > 0 && m > 0 {
        format!("{h} ч {m} мин")
    } else if h > 0 {
        format!("{h} ч")
    } else {
        format!("{m} мин")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_stays_on_main() {
        let mut page = BatteryPage::demo();
        assert_eq!(page.summary(), "76%");
        assert_eq!(page.info.status, BatteryStatus::Discharging);
        assert_eq!(page.info.seconds_left, Some(5 * 3600));
        assert!(!page.powersave);
        assert!(!page.on_back());
        assert!(!page.wants_keyboard());
        assert!(!page.keyboard_secret());
        page.show("detail");
        page.show("");
        assert!(!page.on_back());
        assert!((8..=12).contains(&page.history.len()));
        assert!(page.history.iter().all(|(x, y)| (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y)));
        assert!(page.history_error().is_empty());
        assert!((8..=12).contains(&page.plotted().len()));
    }

    #[test]
    fn empty_view_has_no_collection_phrase() {
        let mut page = BatteryPage::demo();
        let curve = page.history.len();
        page.show("empty");
        assert_eq!(page.summary(), "—");
        assert!(page.plotted().is_empty());
        assert_eq!(page.history.len(), curve);
        let blob = page.phrases().join("\n");
        assert!(blob.contains('—'));
        assert!(blob.contains("Нет батареи"));
        assert!(blob.contains("Нет истории"));
        assert!(!blob.contains("не собирается"));
        assert!(!blob.contains("недоступно"));
        page.show("");
        assert_eq!(page.summary(), "76%");
        assert!((8..=12).contains(&page.plotted().len()));
        page.show("main");
        assert!((8..=12).contains(&page.history.len()));
        assert!(!page.phrases().join("\n").contains("не собирается"));
    }
}
