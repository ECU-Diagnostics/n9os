// Рисование виджета. Ничего не планирует само: кадры запрашивает владелец по needs_redraw().
use super::layout::{self, Mode};
use super::model::{self, ListErr};
use super::thumb::Key;
use super::view::{FilesView, RootState, INDENT};
use crate::draw::{Cv, Fonts, Rgb, BZ_ACCENT_D, BZ_TEXT, BZ_TEXT2, WHITE};

struct Pal {
    text: Rgb,
    text2: Rgb,
    accent: Rgb,
    shadow: bool,
}

/// Длинное имя: середина заменяется «…», расширение сохраняется (как в Dolphin: «КАК-ЗАЙТ…УТБУК.md»).
pub fn fit_middle(name: &str, max_chars: usize) -> String {
    let ch: Vec<char> = name.chars().collect();
    if ch.len() <= max_chars || max_chars < 8 {
        return name.to_string();
    }
    let tail = name.rfind('.').filter(|&i| i > 0 && name.len() - i <= 8).map(|i| name[i..].chars().count()).unwrap_or(0);
    let keep_tail = (tail + 4).min(max_chars / 2);
    let head = max_chars - keep_tail - 1;
    let h: String = ch[..head].iter().collect();
    let t: String = ch[ch.len() - keep_tail..].iter().collect();
    format!("{h}\u{2026}{t}")
}

impl FilesView {
    fn pal(&self) -> Pal {
        if self.style.on_wallpaper {
            Pal { text: WHITE, text2: [0xdd, 0xe2, 0xe6], accent: BZ_ACCENT_D, shadow: true }
        } else if self.style.dark {
            Pal { text: [0xee, 0xf0, 0xf2], text2: [0xa5, 0xad, 0xb3], accent: BZ_ACCENT_D, shadow: false }
        } else {
            Pal { text: BZ_TEXT, text2: BZ_TEXT2, accent: BZ_ACCENT_D, shadow: false }
        }
    }

    fn want_thumbs(&mut self, scale: f32) {
        let g = self.geo();
        if self.mode == Mode::Tree || g.icon < 32.0 {
            self.thumbs.want(vec![]);
            return;
        }
        let px = (g.icon * scale).round() as u32;
        let vis = g.visible(self.scroll, self.rect[3]);
        let mid = vis.start + (vis.end - vis.start) / 2;
        let mut idx: Vec<usize> = vis.filter(|&i| self.items[i].e.thumbable).collect();
        idx.sort_by_key(|&i| (i as i64 - mid as i64).abs());
        let keys = idx.into_iter().map(|i| Key { path: self.items[i].e.path.clone(), mtime: self.items[i].e.mtime, px }).collect();
        self.thumbs.want(keys);
    }

    /// Нарисовать виджет в его прямоугольнике (отсечение ставится и снимается здесь).
    pub fn draw(&mut self, cv: &mut Cv, fonts: &mut Fonts, now: u64) {
        self.dirty = false;
        self.scale = cv.s;
        let [rx, ry, rw, rh] = self.rect;
        let pal = self.pal();
        cv.set_clip(Some([rx, ry, rw, rh]));
        let (ox, oy) = (cv.ox, cv.oy);
        cv.ox = ox + rx;
        cv.oy = oy + ry;
        match self.root_state() {
            RootState::Items => self.draw_items(cv, fonts, &pal),
            st => self.draw_state(cv, fonts, &pal, st),
        }
        // рамка выделения
        if let Some([x, y, w, h]) = self.band {
            let (x, y, w, h) = (x.min(x + w), y.min(y + h), w.abs(), h.abs());
            cv.rr(x, y, w, h, 2.0, pal.accent, 0.18);
            for (bx, by, bw, bh) in [(x, y, w, 1.0), (x, y + h - 1.0, w, 1.0), (x, y, 1.0, h), (x + w - 1.0, y, 1.0, h)] {
                cv.rect(bx, by, bw, bh, pal.accent, 0.9);
            }
        }
        // индикатор масштаба
        if self.indicator_until > now {
            let pct = format!("{}%", (self.zoom / layout::ZOOM_DEFAULT * 100.0).round() as i32);
            let w = cv.txt_w(&mut fonts.med, 14.0, &pct) + 28.0;
            cv.pill(rw / 2.0 - w / 2.0, 12.0, w, 32.0, [0x23, 0x26, 0x29], 0.82);
            cv.txt_c(&mut fonts.med, rw / 2.0, 28.0, 14.0, &pct, WHITE, 1.0);
        }
        cv.ox = ox;
        cv.oy = oy;
        cv.set_clip(None);
        self.want_thumbs(cv.s);
    }

    fn draw_state(&mut self, cv: &mut Cv, fonts: &mut Fonts, pal: &Pal, st: RootState) {
        let (cx, cy) = (self.rect[2] / 2.0, (self.rect[3] / 2.0).min(280.0));
        let (icon, title, sub) = match st {
            RootState::Loading => ("hourglass_empty", "Загрузка\u{2026}", String::new()),
            RootState::Empty => ("folder_open", "Папка пуста", "Файлы и папки появятся здесь".to_string()),
            RootState::Error(ListErr::Denied) => ("lock", "Нет доступа к папке", model::display_path(&self.root)),
            RootState::Error(_) => ("folder_off", "Папка не найдена", model::display_path(&self.root)),
            RootState::Items => return,
        };
        cv.ico(fonts, icon, cx, cy - 30.0, 56.0, pal.text2, 0.8);
        cv.txt_c(&mut fonts.med, cx, cy + 16.0, 17.0, title, pal.text, 0.95);
        if !sub.is_empty() {
            let sub = fit_middle(&sub, 34);
            cv.txt_c(&mut fonts.reg, cx, cy + 40.0, 13.0, &sub, pal.text2, 0.9);
        }
    }

    fn draw_items(&mut self, cv: &mut Cv, fonts: &mut Fonts, pal: &Pal) {
        let g = self.geo();
        let scroll = self.scroll;
        let vis = g.visible(scroll, self.rect[3]);
        let tree_w = self.rect[2];
        for i in vis {
            let r = g.rect(i);
            let (x, y, w, h) = (r[0], r[1] - scroll, r[2], r[3]);
            if y + h < 0.0 || y > self.rect[3] {
                continue;
            }
            let selected = self.sel.contains(&self.items[i].e.path);
            let hot = self.hover == Some(i);
            let pressed = self.pressed == Some(i);
            if selected {
                cv.rr(x + 2.0, y + 2.0, w - 4.0, h - 4.0, 10.0, pal.accent, if hot { 0.38 } else { 0.28 });
                cv.rr(x + 2.0, y + 2.0, w - 4.0, 1.0, 0.5, pal.accent, 0.0);
            } else if hot || pressed {
                cv.rr(x + 2.0, y + 2.0, w - 4.0, h - 4.0, 10.0, pal.text, 0.10);
            }
            if self.is_focus(i) && (selected || hot) {
                for (bx, by, bw, bh) in [(x + 2.0, y + 2.0, w - 4.0, 1.0), (x + 2.0, y + h - 3.0, w - 4.0, 1.0), (x + 2.0, y + 2.0, 1.0, h - 4.0), (x + w - 3.0, y + 2.0, 1.0, h - 4.0)] {
                    cv.rect(bx, by, bw, bh, pal.accent, 0.55);
                }
            }
            let k = if pressed { 0.92 } else { 1.0 };
            match self.mode {
                Mode::Icons => {
                    let z = self.zoom;
                    let icx = x + w / 2.0;
                    let icy = y + 8.0 + z / 2.0;
                    self.draw_icon(cv, i, icx, icy, g.icon * k, pal);
                    let name = fit_middle(&self.items[i].e.name, 30);
                    let top = y + 8.0 + z + 6.0;
                    if pal.shadow {
                        cv.caption(&mut fonts.reg, icx + 0.8, top + 0.9, w - 8.0, &name, [0, 0, 0], 0.55, false);
                    }
                    cv.caption(&mut fonts.reg, icx, top, w - 8.0, &name, pal.text, 1.0, false);
                }
                Mode::Compact => {
                    let ic = g.icon * k;
                    let icx = x + 10.0 + g.icon / 2.0;
                    let cy = y + h / 2.0;
                    self.draw_icon(cv, i, icx, cy, ic, pal);
                    let tx = x + 10.0 + g.icon + 10.0;
                    let mw = x + w - tx - 8.0;
                    let it = &self.items[i];
                    let sec = model::secondary(&it.e);
                    if h >= 44.0 && !sec.is_empty() {
                        let name = it.e.name.clone();
                        cv.txt_fit(&mut fonts.reg, tx, cy - 9.0, 14.0, &name, mw, pal.text, 1.0);
                        cv.txt_fit(&mut fonts.reg, tx, cy + 9.0, 11.5, &sec, mw, pal.text2, 0.95);
                    } else {
                        let name = it.e.name.clone();
                        cv.txt_fit(&mut fonts.reg, tx, cy, 14.0, &name, mw, pal.text, 1.0);
                    }
                }
                Mode::Tree => {
                    let depth = self.items[i].depth as usize;
                    // направляющие
                    for l in 0..depth {
                        cv.rect(8.0 + l as f32 * INDENT + 12.0, y, 1.0, h, pal.text2, 0.22);
                    }
                    let base = 8.0 + depth as f32 * INDENT;
                    if self.chevron_rect(i).is_some() {
                        let name = if self.items[i].open { "expand_more" } else { "chevron_right" };
                        cv.ico(fonts, name, base + 12.0, y + h / 2.0, 20.0, pal.text2, 0.95);
                    }
                    let icx = base + 36.0 + g.icon / 2.0;
                    self.draw_icon(cv, i, icx, y + h / 2.0, g.icon * k, pal);
                    let tx = base + 36.0 + g.icon + 10.0;
                    let date_w = if tree_w >= 520.0 { 96.0 } else { 0.0 };
                    let it = &self.items[i];
                    let sec = model::secondary(&it.e);
                    let sec_w = if sec.is_empty() { 0.0 } else { cv.txt_w(&mut fonts.reg, 12.5, &sec) + 12.0 };
                    let mw = (tree_w - tx - 12.0 - sec_w - date_w).max(30.0);
                    let name = it.e.name.clone();
                    let name = fit_middle(&name, 60);
                    cv.txt_fit(&mut fonts.reg, tx, y + h / 2.0, 15.0, &name, mw, pal.text, 1.0);
                    let mut rxp = tree_w - 12.0;
                    if date_w > 0.0 {
                        cv.txt_r(&mut fonts.reg, rxp, y + h / 2.0, 12.5, &model::date_str(it.e.mtime), pal.text2, 0.95);
                        rxp -= date_w;
                    }
                    if !sec.is_empty() {
                        cv.txt_r(&mut fonts.reg, rxp, y + h / 2.0, 12.5, &sec, pal.text2, 0.95);
                    }
                }
            }
        }
    }

    /// Значок объекта: миниатюра (если готова), иначе значок темы Breeze.
    fn draw_icon(&mut self, cv: &mut Cv, i: usize, cx: f32, cy: f32, size: f32, pal: &Pal) {
        let _ = pal;
        let (path, mtime, thumbable, icon) = {
            let it = &self.items[i].e;
            (it.path.clone(), it.mtime, it.thumbable, it.icon.clone())
        };
        if thumbable && self.mode != Mode::Tree && size >= 32.0 {
            let px = (self.geo().icon * cv.s).round() as u32;
            let key = Key { path, mtime, px };
            if let Some(pm) = self.thumbs.get(&key) {
                let (w, h) = (pm.width() as f32 / cv.s, pm.height() as f32 / cv.s);
                let (x, y) = (cx - w / 2.0, cy - h / 2.0);
                cv.rr(x - 1.5, y - 1.5, w + 3.0, h + 3.0, 3.0, [0xff, 0xff, 0xff], 0.96);
                cv.rr(x - 1.5, y - 1.5, w + 3.0, h + 3.0, 3.0, [0, 0, 0], 0.10);
                cv.rr(x - 0.5, y - 0.5, w + 1.0, h + 1.0, 2.0, [0xff, 0xff, 0xff], 1.0);
                cv.blit(pm, x, y, 1.0);
                return;
            }
        }
        if let Some(p) = icon {
            cv.app_icon_c(&p, cx, cy, size, 1.0);
        } else {
            cv.rr(cx - size * 0.35, cy - size * 0.42, size * 0.7, size * 0.84, 4.0, pal.text2, 0.4);
        }
    }
}
