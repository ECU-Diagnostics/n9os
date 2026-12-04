//! Виджеты в логических dp. Рисование только через `n9_gfx::Canvas` (CPU-пиксели или команды GPU).
//! Хром (фон, карточка, текст, разделитель) — `theme::live`, кегль текста — `theme::dp_text`.
//! Акцент #3daee9, кружок значка и белая ручка не подменяются.
use crate::ime::mask_secret;
use crate::theme;
use n9_gfx::{Color, Rect, TextStyle};

pub struct Row<'a> {
    pub icon_bg: [u8; 3],
    pub glyph: char,
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub trailing: Option<&'a str>,
    pub chevron: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    Danger,
}

pub const HEADER_H: f32 = 64.0;
pub const PAD: f32 = 12.0;
pub const ROW_SUB: f32 = 72.0;
pub const ROW_PLAIN: f32 = 56.0;
pub const SLIDER_H: f32 = 84.0;
pub const BTN_H: f32 = 64.0;
pub const FIELD_H: f32 = 76.0;
pub const KV_H: f32 = 52.0;
pub const SECTION_H: f32 = 36.0;

/// Рамка поля в покое.
const FIELD_BORDER: [u8; 3] = [0xc4, 0xc8, 0xcc];
/// Текст ряда и дорожка слайдера начинаются здесь — slider_value_from_x завязан на 72.
const TEXT_X: f32 = 72.0;
const CARD_R: f32 = 10.0;
const CARD_INSET_Y: f32 = 4.0;

/// Текст внутри поля поиска: пустое значение — серый плейсхолдер «Поиск».
pub fn search_text(value: &str) -> (&str, bool) {
    if value.is_empty() {
        ("Поиск", true)
    } else {
        (value, false)
    }
}

pub fn row_height(subtitle: bool) -> f32 {
    if subtitle {
        ROW_SUB
    } else {
        ROW_PLAIN
    }
}

/// Дорожка слайдера от x=72 до vw-16. Результат зажат в 0..=1.
pub fn slider_value_from_x(x: f32, vw: f32) -> f32 {
    let x0 = 72.0;
    let x1 = vw - 16.0;
    if !(x1 > x0) || !x.is_finite() {
        return 0.0;
    }
    ((x - x0) / (x1 - x0)).clamp(0.0, 1.0)
}

pub fn back_hit(x: f32, y_viewport: f32) -> bool {
    x < 56.0 && y_viewport < HEADER_H && y_viewport >= 0.0
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn col(rgb: [u8; 3]) -> Color {
    Color::rgba(rgb[0], rgb[1], rgb[2], 255)
}

fn style(medium: bool, dp: f32, rgb: [u8; 3]) -> TextStyle {
    // Единственная точка кегля и цвета текста: отступы и значок на кружке сюда не входят.
    let dp = theme::dp_text(dp);
    let rgb = theme::live(rgb);
    if medium {
        TextStyle::medium(dp, col(rgb))
    } else {
        TextStyle::regular(dp, col(rgb))
    }
}

/// Обёртка над `n9_gfx::Canvas`: виджеты настроек в dp со скроллом `scroll` и шапкой HEADER_H.
pub struct Canvas<'a, 'b> {
    pub cv: &'a mut n9_gfx::Canvas<'b>,
    pub scroll: f32,
    pub vw: f32,
    pub vh: f32,
    /// Сфокусированное поле: x, y, w, h в логических координатах поверхности.
    pub focus_box: Option<[f32; 4]>,
    /// content-y пальца, пока он держит ряд (не прокрутка и не слайдер). Ряд под ним — HIGHLIGHT.
    pub pressed_y: Option<f32>,
}

impl Canvas<'_, '_> {
    fn view_y(&self, content_y: f32) -> f32 {
        content_y - self.scroll + HEADER_H
    }

    /// Виден ли блок в области под шапкой (элементы вне её не рисуем вовсе).
    fn vis(&self, vy: f32, h: f32) -> bool {
        vy + h > HEADER_H && vy < self.vh
    }

    fn fill_round(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32, rgb: [u8; 3]) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        self.cv.rrect(Rect::new(x, y, w, h), rad.clamp(0.0, w.min(h) / 2.0), col(rgb));
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, rgb: [u8; 3]) {
        self.cv.circle(cx, cy, r.max(0.5 / self.cv.scale.max(0.1)), col(rgb));
    }

    /// Строка по вертикали по центру полосы (y, h), слева от x.
    fn text_band(&mut self, medium: bool, x: f32, y: f32, h: f32, s: &str, dp: f32, rgb: [u8; 3]) {
        let st = style(medium, dp, rgb);
        let top = y + (h - st.line_h()) * 0.5;
        self.cv.text(x, top, s, &st);
    }

    fn fit(&mut self, medium: bool, s: &str, dp: f32, max_dp: f32) -> String {
        let st = style(medium, dp, theme::TEXT);
        // measure/scale туда-обратно теряет долю пикселя, и строка ровно в лимит
        // получала «…», хотя на экране после неё ещё пусто.
        if self.cv.measure(s, &st) <= max_dp + 0.5 {
            return s.to_string();
        }
        self.cv.ellipsize(s, &st, max_dp.max(0.0))
    }

    fn width(&mut self, medium: bool, s: &str, dp: f32) -> f32 {
        self.cv.measure(s, &style(medium, dp, theme::TEXT))
    }

    fn icon(&mut self, cx: f32, cy: f32, ch: char, dp: f32, rgb: [u8; 3]) {
        if ch == '\0' {
            return;
        }
        self.cv.icon(ch, cx, cy, dp, col(rgb));
    }

    fn hit_row(&self, y: f32, h: f32) -> bool {
        match self.pressed_y {
            Some(py) => py >= y && py < y + h,
            None => false,
        }
    }

    /// Карточка на всю ширину с отступом PAD. Нажатие — HIGHLIGHT.
    fn card(&mut self, vy: f32, h: f32, pressed: bool) {
        let w = (self.vw - 2.0 * PAD).max(0.0);
        let ch = (h - 2.0 * CARD_INSET_Y).max(0.0);
        let bg = if pressed {
            theme::live(theme::HIGHLIGHT)
        } else {
            theme::live(theme::CARD)
        };
        self.fill_round(PAD, vy + CARD_INSET_Y, w, ch, CARD_R, bg);
    }

    pub fn clear(&mut self) {
        self.cv.clear(col(theme::live(theme::BG)));
        self.focus_box = None;
    }

    /// Шапка цвета фона, текст и стрелка theme::BACK. Не скроллится.
    pub fn header(&mut self, title: &str, back: bool) {
        self.cv.rect(Rect::new(0.0, 0.0, self.vw, HEADER_H), col(theme::live(theme::BG)));
        self.cv.rect(
            Rect::new(0.0, HEADER_H - 1.0, self.vw, 1.0),
            col(theme::live(theme::SEPARATOR)),
        );
        if back {
            self.icon(24.0, HEADER_H * 0.5, theme::BACK, 24.0, theme::live(theme::TEXT));
        }
        let x = if back { 56.0 } else { PAD };
        let max_w = (self.vw - x - PAD).max(0.0);
        let fitted = self.fit(true, title, 22.0, max_w);
        self.text_band(true, x, 0.0, HEADER_H, &fitted, 22.0, theme::TEXT);
    }

    pub fn section(&mut self, y: f32, label: &str) -> f32 {
        let vy = self.view_y(y);
        if self.vis(vy, SECTION_H) {
            let fitted = self.fit(false, label, 12.0, (self.vw - 2.0 * PAD).max(0.0));
            self.text_band(false, PAD, vy, SECTION_H, &fitted, 12.0, theme::TEXT_DIM);
        }
        SECTION_H
    }

    fn row_icon(&mut self, vy: f32, h: f32, row: &Row<'_>) {
        if row.glyph == '\0' {
            return;
        }
        let cx = PAD + 28.0;
        let cy = vy + h * 0.5;
        self.fill_circle(cx, cy, 20.0, row.icon_bg);
        self.icon(cx, cy, row.glyph, 22.0, theme::WHITE);
    }

    pub fn row(&mut self, y: f32, row: &Row<'_>) -> f32 {
        let h = row_height(row.subtitle.is_some());
        let vy = self.view_y(y);
        if !self.vis(vy, h) {
            return h;
        }
        self.card(vy, h, self.hit_row(y, h));
        self.row_icon(vy, h, row);
        let mut right = self.vw - PAD;
        if row.chevron {
            self.icon(
                self.vw - 28.0,
                vy + h * 0.5,
                theme::CHEVRON,
                24.0,
                theme::live(theme::TEXT_DIM),
            );
            right = self.vw - 48.0;
        }
        if let Some(tr) = row.trailing {
            if tr == "\u{2713}" {
                // В Noto нет U+2713: рисуем значок Material, иначе на кадре пустой квадрат.
                self.icon(right - 12.0, vy + h * 0.5, theme::CHECK, 22.0, theme::PRIMARY);
                right -= 36.0;
            } else if !tr.is_empty() {
                let fitted = self.fit(false, tr, 14.0, (right - TEXT_X).max(0.0));
                let tw = self.width(false, &fitted, 14.0);
                let x = (right - tw).max(TEXT_X);
                self.text_band(false, x, vy, h, &fitted, 14.0, theme::TEXT_DIM);
                right = x - 8.0;
            }
        }
        self.row_texts(vy, h, row, (right - 8.0 - TEXT_X).max(0.0));
        h
    }

    fn row_texts(&mut self, vy: f32, h: f32, row: &Row<'_>, max_dp: f32) {
        if let Some(sub) = row.subtitle {
            let tst = style(true, 16.0, theme::TEXT);
            let sst = style(false, 13.0, theme::TEXT_DIM);
            let (th, sh) = (tst.line_h(), sst.line_h());
            let gap = 2.0;
            let top = vy + (h - (th + gap + sh)) * 0.5;
            let title = self.cv.ellipsize(row.title, &tst, max_dp.max(0.0));
            let sub_s = self.cv.ellipsize(sub, &sst, max_dp.max(0.0));
            self.cv.text(TEXT_X, top, &title, &tst);
            self.cv.text(TEXT_X, top + th + gap, &sub_s, &sst);
        } else {
            let title = self.fit(true, row.title, 16.0, max_dp);
            self.text_band(true, TEXT_X, vy, h, &title, 16.0, theme::TEXT);
        }
    }

    pub fn toggle(&mut self, y: f32, row: &Row<'_>, on: bool) -> f32 {
        let h = row_height(row.subtitle.is_some());
        let vy = self.view_y(y);
        if !self.vis(vy, h) {
            return h;
        }
        self.card(vy, h, self.hit_row(y, h));
        self.row_icon(vy, h, row);
        let tx = self.vw - PAD - 16.0 - 52.0;
        let ty = vy + (h - 32.0) * 0.5;
        // Дорожка серая / акцент, бегунок белый.
        let track = if on { theme::PRIMARY } else { [0xbc, 0xc0, 0xc4] };
        self.fill_round(tx, ty, 52.0, 32.0, 16.0, track);
        let knob_r = 10.0;
        let pad = 6.0;
        let cx = if on { tx + 52.0 - pad - knob_r } else { tx + pad + knob_r };
        self.fill_circle(cx, ty + 16.0, knob_r, theme::WHITE);
        self.row_texts(vy, h, row, (tx - 12.0 - TEXT_X).max(0.0));
        h
    }

    pub fn slider(&mut self, y: f32, row: &Row<'_>, value: f32) -> f32 {
        let h = SLIDER_H;
        let vy = self.view_y(y);
        let v = unit(value);
        if !self.vis(vy, h) {
            return h;
        }
        self.card(vy, h, self.hit_row(y, h));
        if row.glyph != '\0' {
            let cx = PAD + 28.0;
            let cy = vy + 28.0;
            self.fill_circle(cx, cy, 20.0, row.icon_bg);
            self.icon(cx, cy, row.glyph, 22.0, theme::WHITE);
        }
        let pct = format!("{}%", (v * 100.0).round() as i32);
        let pw = self.width(false, &pct, 14.0);
        let pct_x = (self.vw - PAD - pw).max(TEXT_X);
        self.text_band(false, pct_x, vy + 4.0, 40.0, &pct, 14.0, theme::TEXT);
        let title = self.fit(true, row.title, 16.0, (pct_x - 8.0 - TEXT_X).max(0.0));
        self.text_band(true, TEXT_X, vy + 4.0, 40.0, &title, 16.0, theme::TEXT);

        let x0 = 72.0;
        let x1 = (self.vw - 16.0).max(x0);
        let ty = vy + 52.0;
        self.fill_round(x0, ty, x1 - x0, 4.0, 2.0, theme::live(theme::TILE_OFF));
        let fill_w = (x1 - x0) * v;
        if fill_w > 0.5 {
            self.fill_round(x0, ty, fill_w, 4.0, 2.0, theme::ACCENT);
        }
        let kx = x0 + (x1 - x0) * v;
        self.fill_circle(kx, ty + 2.0, 11.0, theme::ACCENT);
        self.fill_circle(kx, ty + 2.0, 8.0, theme::WHITE);
        h
    }

    pub fn button(&mut self, y: f32, label: &str, kind: BtnKind) -> f32 {
        let vy = self.view_y(y);
        if self.vis(vy, BTN_H) {
            let w = (self.vw - 2.0 * PAD).max(0.0);
            let by = vy + 8.0;
            let bh = 48.0;
            let fg = match kind {
                BtnKind::Primary => {
                    self.fill_round(PAD, by, w, bh, 8.0, theme::PRIMARY);
                    theme::ON_PRIMARY
                }
                BtnKind::Secondary => {
                    self.fill_round(PAD, by, w, bh, 8.0, theme::live(theme::CARD));
                    self.cv.stroke_rrect(
                        Rect::new(PAD, by, w, bh),
                        8.0,
                        1.5,
                        col(theme::PRIMARY),
                    );
                    theme::PRIMARY
                }
                BtnKind::Danger => {
                    self.fill_round(PAD, by, w, bh, 8.0, theme::ERROR);
                    theme::WHITE
                }
            };
            let fitted = self.fit(true, label, 16.0, (w - 32.0).max(0.0));
            let tw = self.width(true, &fitted, 16.0);
            let x = PAD + (w - tw).max(0.0) * 0.5;
            self.text_band(true, x, by, bh, &fitted, 16.0, fg);
        }
        BTN_H
    }

    pub fn field(&mut self, y: f32, label: &str, value: &str, focused: bool, secret: bool) -> f32 {
        let vy = self.view_y(y);
        let box_y = vy + 20.0;
        let box_w = (self.vw - 2.0 * PAD).max(0.0);
        if focused {
            self.focus_box = Some([PAD, box_y, box_w, 48.0]);
        }
        if !self.vis(vy, FIELD_H) {
            return FIELD_H;
        }
        let lab = self.fit(false, label, 12.0, box_w);
        self.text_band(false, PAD, vy, 20.0, &lab, 12.0, theme::TEXT_DIM);
        // Поле — карточка темы. Белая только ручка тумблера и слайдера.
        self.fill_round(PAD, box_y, box_w, 48.0, 8.0, theme::live(theme::CARD));
        let border = if focused { theme::PRIMARY } else { FIELD_BORDER };
        let bw = if focused { 2.0 } else { 1.0 };
        self.cv.stroke_rrect(Rect::new(PAD, box_y, box_w, 48.0), 8.0, bw, col(border));
        // Подпись уже над полем: пустой секрет не пишет второе «Пароль» внутрь рамки.
        let (shown, tc) = if secret && value.is_empty() {
            (String::new(), theme::TEXT_DIM)
        } else if secret {
            (mask_secret(value), theme::TEXT)
        } else {
            (value.to_string(), theme::TEXT)
        };
        let fitted = self.fit(false, &shown, 16.0, (box_w - 32.0).max(0.0));
        self.text_band(false, PAD + 16.0, box_y, 48.0, &fitted, 16.0, tc);
        FIELD_H
    }

    /// Поле поиска как в KDE System Settings: лупа слева, серый плейсхолдер «Поиск» внутри.
    pub fn search_field(&mut self, y: f32, value: &str, focused: bool) -> f32 {
        let vy = self.view_y(y);
        let box_y = vy + (FIELD_H - 48.0) / 2.0;
        let box_w = (self.vw - 2.0 * PAD).max(0.0);
        if focused {
            self.focus_box = Some([PAD, box_y, box_w, 48.0]);
        }
        if !self.vis(vy, FIELD_H) {
            return FIELD_H;
        }
        self.fill_round(PAD, box_y, box_w, 48.0, 8.0, theme::live(theme::CARD));
        let border = if focused { theme::PRIMARY } else { FIELD_BORDER };
        let bw = if focused { 2.0 } else { 1.0 };
        self.cv.stroke_rrect(Rect::new(PAD, box_y, box_w, 48.0), 8.0, bw, col(border));
        self.icon(PAD + 26.0, box_y + 24.0, '\u{e8b6}', 22.0, theme::TEXT_DIM);
        let (shown, is_placeholder) = search_text(value);
        let tc = if is_placeholder { theme::TEXT_DIM } else { theme::TEXT };
        let fitted = self.fit(false, shown, 16.0, (box_w - 60.0).max(0.0));
        self.text_band(false, PAD + 48.0, box_y, 48.0, &fitted, 16.0, tc);
        FIELD_H
    }

    pub fn kv(&mut self, y: f32, key: &str, value: &str) -> f32 {
        let vy = self.view_y(y);
        if self.vis(vy, KV_H) {
            let avail = (self.vw - 2.0 * PAD - 8.0).max(0.0);
            let gap = 12.0;
            let key_w = self.width(false, key, 14.0);
            let val_w = self.width(false, value, 14.0);
            // Короткое значение не отъедает половину строки: «Файловая система» + «btrfs» целиком.
            let (key_max, value_max) = if key_w + gap + val_w <= avail {
                (key_w, val_w)
            } else {
                let value_max = val_w.min(avail * 0.45);
                ((avail - value_max - gap).max(0.0), value_max)
            };
            let k = self.fit(false, key, 14.0, key_max);
            let v = self.fit(false, value, 14.0, value_max);
            self.text_band(false, PAD, vy, KV_H, &k, 14.0, theme::TEXT_DIM);
            let vw = self.width(false, &v, 14.0);
            let x = (self.vw - PAD - vw).max(PAD + key_max + gap);
            self.text_band(false, x, vy, KV_H, &v, 14.0, theme::TEXT);
        }
        KV_H
    }

    pub fn paragraph(&mut self, y: f32, text: &str) -> f32 {
        let st = style(false, 14.0, theme::TEXT_DIM);
        let lines = self.cv.wrap(text, &st, (self.vw - 2.0 * PAD).max(0.0), 0);
        let h = lines.len() as f32 * 20.0;
        let vy = self.view_y(y);
        if h > 0.0 && self.vis(vy, h) {
            for (i, line) in lines.iter().enumerate() {
                self.text_band(false, PAD, vy + i as f32 * 20.0, 20.0, line, 14.0, theme::TEXT_DIM);
            }
        }
        h
    }

    pub fn empty(&mut self, y: f32, text: &str) -> f32 {
        let st = style(false, 16.0, theme::TEXT_DIM);
        let lines = self.cv.wrap(text, &st, (self.vw - 2.0 * PAD).max(0.0), 0);
        let n = lines.len().max(1) as f32;
        let h = 24.0 + n * 24.0 + 24.0;
        let vy = self.view_y(y);
        if self.vis(vy, h) {
            for (i, line) in lines.iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let w = self.width(false, line, 16.0);
                let x = ((self.vw - w) * 0.5).max(PAD);
                self.text_band(false, x, vy + 24.0 + i as f32 * 24.0, 24.0, line, 16.0, theme::TEXT_DIM);
            }
        }
        h
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_placeholder_only_when_empty() {
        assert_eq!(super::search_text(""), ("Поиск", true));
        assert_eq!(super::search_text("экран"), ("экран", false));
    }
}
