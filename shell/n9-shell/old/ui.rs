// Интерфейс в стиле rust-ui / shadcn (тёмная нейтральная тема): карточки со скруглением,
// переключатели-«пилюли», тонкие ползунки с круглым бегунком, вкладки в «утопленной» плашке.
// Немедленный режим: каждый кадр заново раскладываем виджеты и собираем зоны нажатия.
use crate::sys::{self, App, Status};
use crate::text::Text;
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};

type Rgb = [u8; 3];
const BG: Rgb = [0x0a, 0x0a, 0x0a];
const CARD: Rgb = [0x17, 0x17, 0x17];
const BORDER: Rgb = [0x2e, 0x2e, 0x2e];
const MUTED: Rgb = [0x26, 0x26, 0x26];
const FG: Rgb = [0xfa, 0xfa, 0xfa];
const MUTED_FG: Rgb = [0xa1, 0xa1, 0xa1];
const PRIMARY: Rgb = [0xe5, 0xe5, 0xe5];
const PRIMARY_FG: Rgb = [0x17, 0x17, 0x17];
const DESTRUCTIVE: Rgb = [0xff, 0x64, 0x67];
const RADIUS: f32 = 10.0;

const TABS: [&str; 3] = ["Главная", "Приложения", "Система"];

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Tab(usize),
    Wifi,
    Wwan,
    Bt,
    Torch,
    Mute,
    Bright,
    Volume,
    Launch(usize),
    Lock,
    Reboot,
    Poweroff,
}

pub struct Hit {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub act: Act,
}

pub struct Ui {
    pub tab: usize,
    pub scroll: f32,
    pub max_scroll: f32,
    pub hits: Vec<Hit>,
    pub st: Status,
    pub apps: Vec<App>,
    pub armed: Option<Act>,       // опасная кнопка ждёт второго нажатия
    pub drag: Option<(Act, f32)>, // ползунок и его значение во время перетаскивания
    pub pressed: Option<Act>,     // подсветка нажатия
    regular: Text,
    medium: Text,
    s: f32,        // масштаб логические → физические пиксели
    clip_top: f32, // зоны нажатия содержимого выше этой линии отбрасываются
}

impl Ui {
    pub fn new() -> Self {
        Ui {
            tab: 0,
            scroll: 0.0,
            max_scroll: 0.0,
            hits: vec![],
            st: Status::default(),
            apps: sys::load_apps(),
            armed: None,
            drag: None,
            pressed: None,
            regular: Text::new(&["NotoSans-Regular.ttf", "DejaVuSans.ttf"]),
            medium: Text::new(&["NotoSans-Medium.ttf", "NotoSans-SemiBold.ttf", "NotoSans-Regular.ttf"]),
            s: 1.0,
            clip_top: 0.0,
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<&Hit> {
        self.hits.iter().rev().find(|h| x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h)
    }

    pub fn slider_value(&self, act: Act, x: f32) -> Option<f32> {
        let h = self.hits.iter().find(|h| h.act == act)?;
        // бегунок не выходит за края дорожки: отступ = радиус бегунка
        Some(((x - h.x - 10.0) / (h.w - 20.0)).clamp(0.0, 1.0))
    }

    pub fn tap(&mut self, act: Act) {
        let st = &mut self.st;
        match act {
            Act::Tab(i) => {
                self.tab = i;
                self.scroll = 0.0;
            }
            Act::Wifi => {
                st.wifi = !st.wifi;
                sys::set_wifi(st.wifi)
            }
            Act::Wwan => {
                st.wwan = !st.wwan;
                sys::set_wwan(st.wwan)
            }
            Act::Bt => {
                st.bt = !st.bt;
                sys::set_bt(st.bt)
            }
            Act::Torch => {
                st.torch = !st.torch;
                sys::set_torch(st.torch)
            }
            Act::Mute => {
                st.muted = !st.muted;
                sys::toggle_mute()
            }
            Act::Launch(i) => {
                if let Some(a) = self.apps.get(i) {
                    sys::launch(&a.exec)
                }
            }
            Act::Lock => sys::spawn("loginctl", &["lock-session"]),
            Act::Reboot | Act::Poweroff => {
                if self.armed == Some(act) {
                    let verb = if act == Act::Reboot { "reboot" } else { "poweroff" };
                    sys::spawn("systemctl", &[verb]);
                } else {
                    self.armed = Some(act);
                    return;
                }
            }
            Act::Bright | Act::Volume => {}
        }
        self.armed = None;
    }

    pub fn slide(&mut self, act: Act, v: f32, apply: bool) {
        match act {
            Act::Bright => {
                self.st.bright = v;
                if apply {
                    sys::set_bright(v)
                }
            }
            Act::Volume => {
                self.st.volume = v;
                if apply {
                    sys::set_volume(v)
                }
            }
            _ => {}
        }
    }

    // ---------- примитивы (координаты логические) ----------
    fn rr_path(&self, x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
        let s = self.s;
        let (x, y, w, h) = (x * s, y * s, w * s, h * s);
        let r = (r * s).min(w / 2.0).min(h / 2.0);
        let k = r * 0.4477; // r·(1 − 0.5523): контрольные точки кубической дуги
        let mut pb = PathBuilder::new();
        pb.move_to(x + r, y);
        pb.line_to(x + w - r, y);
        pb.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
        pb.line_to(x + w, y + h - r);
        pb.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
        pb.line_to(x + r, y + h);
        pb.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
        pb.line_to(x, y + r);
        pb.cubic_to(x, y + k, x + k, y, x + r, y);
        pb.close();
        pb.finish()
    }

    fn paint(c: Rgb) -> Paint<'static> {
        let mut p = Paint::default();
        p.set_color_rgba8(c[0], c[1], c[2], 255);
        p.anti_alias = true;
        p
    }

    fn fill(&self, pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgb) {
        if let Some(p) = self.rr_path(x, y, w, h, r) {
            pm.fill_path(&p, &Self::paint(c), FillRule::Winding, Transform::identity(), None);
        }
    }

    /// Рамка в 1 физический пиксель по внутреннему краю.
    fn outline(&self, pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgb) {
        let t = 0.5 / self.s;
        if let Some(p) = self.rr_path(x + t, y + t, w - 2.0 * t, h - 2.0 * t, r) {
            let st = Stroke { width: 1.0, ..Stroke::default() };
            pm.stroke_path(&p, &Self::paint(c), &st, Transform::identity(), None);
        }
    }

    fn hline(&self, pm: &mut Pixmap, x: f32, y: f32, w: f32, c: Rgb) {
        let s = self.s;
        if let Some(r) = Rect::from_xywh((x * s).round(), (y * s).round(), (w * s).round(), 1.0) {
            pm.fill_rect(r, &Self::paint(c), Transform::identity(), None);
        }
    }

    fn circle(&self, pm: &mut Pixmap, cx: f32, cy: f32, r: f32, c: Rgb) {
        if let Some(p) = PathBuilder::from_circle(cx * self.s, cy * self.s, r * self.s) {
            pm.fill_path(&p, &Self::paint(c), FillRule::Winding, Transform::identity(), None);
        }
    }

    fn tw(&mut self, t: &str, size: f32, bold: bool) -> f32 {
        let (s, px) = (self.s, (size * self.s).round() as u32);
        let f = if bold { &mut self.medium } else { &mut self.regular };
        f.width(t, px) / s
    }

    /// Текст, вертикально центрированный по линии cy (по высоте прописных).
    fn text(&mut self, pm: &mut Pixmap, x: f32, cy: f32, t: &str, size: f32, bold: bool, c: Rgb) {
        let s = self.s;
        let px = (size * s).round() as u32;
        let (bw, bh) = (pm.width() as i32, pm.height() as i32);
        let f = if bold { &mut self.medium } else { &mut self.regular };
        let top = (cy + 0.36 * size) * s - f.ascent(px);
        f.draw(pm.data_mut(), bw, bh, x * s, top, t, px, c);
    }

    fn text_right(&mut self, pm: &mut Pixmap, xr: f32, cy: f32, t: &str, size: f32, bold: bool, c: Rgb) {
        let w = self.tw(t, size, bold);
        self.text(pm, xr - w, cy, t, size, bold, c);
    }

    fn text_center(&mut self, pm: &mut Pixmap, cx: f32, cy: f32, t: &str, size: f32, bold: bool, c: Rgb) {
        let w = self.tw(t, size, bold);
        self.text(pm, cx - w / 2.0, cy, t, size, bold, c);
    }

    /// Обрезает строку под ширину, добавляя «…».
    fn fit(&mut self, t: &str, size: f32, bold: bool, w: f32) -> String {
        if self.tw(t, size, bold) <= w {
            return t.to_string();
        }
        let mut v: Vec<char> = t.chars().collect();
        while !v.is_empty() {
            v.pop();
            let c: String = v.iter().collect::<String>() + "…";
            if self.tw(&c, size, bold) <= w {
                return c;
            }
        }
        String::new()
    }

    fn hit_add(&mut self, x: f32, y: f32, w: f32, h: f32, act: Act) {
        let y0 = y.max(self.clip_top);
        if y + h > y0 {
            self.hits.push(Hit { x, y: y0, w, h: y + h - y0, act });
        }
    }

    // ---------- виджеты ----------
    fn card(&mut self, pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, title: &str, desc: &str) -> f32 {
        self.fill(pm, x, y, w, h, RADIUS + 2.0, CARD);
        self.outline(pm, x, y, w, h, RADIUS + 2.0, BORDER);
        self.text(pm, x + 18.0, y + 28.0, title, 17.0, true, FG);
        self.text(pm, x + 18.0, y + 50.0, desc, 13.0, false, MUTED_FG);
        y + 68.0
    }

    fn switch(&mut self, pm: &mut Pixmap, xr: f32, cy: f32, on: bool) {
        let (w, h) = (44.0, 24.0);
        let (x, y) = (xr - w, cy - h / 2.0);
        self.fill(pm, x, y, w, h, h / 2.0, if on { PRIMARY } else { MUTED });
        if !on {
            self.outline(pm, x, y, w, h, h / 2.0, BORDER);
        }
        let tx = if on { x + w - h / 2.0 } else { x + h / 2.0 };
        self.circle(pm, tx, cy, h / 2.0 - 2.5, if on { PRIMARY_FG } else { FG });
    }

    /// Строка «подпись + пояснение + переключатель», вся строка нажимается.
    fn switch_row(&mut self, pm: &mut Pixmap, x: f32, y: f32, w: f32, label: &str, sub: &str, on: bool, act: Act) -> f32 {
        let h = 58.0;
        if self.pressed == Some(act) {
            self.fill(pm, x - 8.0, y + 2.0, w + 16.0, h - 4.0, RADIUS, MUTED);
        }
        let sub = self.fit(sub, 13.0, false, w - 64.0);
        self.text(pm, x, y + 21.0, label, 15.0, true, FG);
        self.text(pm, x, y + 41.0, &sub, 13.0, false, MUTED_FG);
        self.switch(pm, x + w, y + h / 2.0, on);
        self.hit_add(x - 8.0, y, w + 16.0, h, act);
        y + h
    }

    fn slider_row(&mut self, pm: &mut Pixmap, x: f32, y: f32, w: f32, label: &str, v: f32, act: Act) -> f32 {
        let v = v.clamp(0.0, 1.0);
        self.text(pm, x, y + 18.0, label, 15.0, true, FG);
        self.text_right(pm, x + w, y + 18.0, &format!("{}%", (v * 100.0).round() as i32), 14.0, false, MUTED_FG);
        let cy = y + 48.0;
        let r = 10.0;
        let (tx, tw) = (x + r, w - 2.0 * r);
        self.fill(pm, tx, cy - 3.0, tw, 6.0, 3.0, MUTED);
        self.fill(pm, tx, cy - 3.0, (tw * v).max(6.0), 6.0, 3.0, PRIMARY);
        let kx = tx + tw * v;
        let big = self.drag.map(|d| d.0) == Some(act);
        self.circle(pm, kx, cy, if big { r + 3.0 } else { r }, PRIMARY);
        self.circle(pm, kx, cy, if big { r + 1.5 } else { r - 1.5 }, BG);
        self.circle(pm, kx, cy, if big { r - 1.0 } else { r - 4.0 }, PRIMARY);
        self.hit_add(x, cy - 22.0, w, 44.0, act);
        y + 74.0
    }

    /// kind: 0 — обычная (outline), 1 — основная, 2 — опасная.
    fn button(&mut self, pm: &mut Pixmap, x: f32, y: f32, w: f32, label: &str, kind: u8, act: Act) -> f32 {
        let h = 44.0;
        let down = self.pressed == Some(act);
        let (bg, fg) = match kind {
            1 => (if down { [0xc8; 3] } else { PRIMARY }, PRIMARY_FG),
            2 => (if down { [0xb0, 0x3a, 0x3c] } else { [0x5c, 0x1a, 0x1c] }, DESTRUCTIVE),
            _ => (if down { MUTED } else { CARD }, FG),
        };
        self.fill(pm, x, y, w, h, RADIUS, bg);
        if kind == 0 {
            self.outline(pm, x, y, w, h, RADIUS, BORDER);
        }
        self.text_center(pm, x + w / 2.0, y + h / 2.0, label, 15.0, true, fg);
        self.hit_add(x, y, w, h, act);
        y + h + 10.0
    }

    // ---------- кадр ----------
    pub fn draw(&mut self, pm: &mut Pixmap, scale: f32, lw: f32, lh: f32) {
        self.s = scale;
        self.hits.clear();
        pm.fill(tiny_skia::Color::from_rgba8(BG[0], BG[1], BG[2], 255));
        let st = self.st.clone();
        let pad = 16.0;
        let (x0, w0) = (pad, lw - 2.0 * pad);

        let bat = if st.battery >= 0 {
            format!("{}%{}", st.battery, if st.charging { " ⚡" } else { "" })
        } else {
            "—".into()
        };
        let top = 132.0; // высота шапки
        self.clip_top = top;

        // ---- содержимое (рисуется первым, шапка ложится сверху) ----
        let mut y = top + 4.0 - if self.tab == 1 { self.scroll } else { 0.0 };
        let (ix, iw) = (x0 + 18.0, w0 - 36.0);
        match self.tab {
            0 => {
                let h = 68.0 + 4.0 * 58.0 + 10.0;
                let mut yy = self.card(pm, x0, y, w0, h, "Связь", "Радиомодули телефона");
                let wifi = if st.wifi_ssid.is_empty() {
                    if st.wifi { "Не подключено" } else { "Выключен" }.to_string()
                } else {
                    format!("Подключено: {}", st.wifi_ssid)
                };
                yy = self.switch_row(pm, ix, yy, iw, "Wi-Fi", &wifi, st.wifi, Act::Wifi);
                self.hline(pm, ix, yy, iw, BORDER);
                let op = if st.operator.is_empty() { "Оператор не найден".to_string() } else { st.operator.clone() };
                yy = self.switch_row(pm, ix, yy, iw, "Мобильные данные", &op, st.wwan, Act::Wwan);
                self.hline(pm, ix, yy, iw, BORDER);
                yy = self.switch_row(pm, ix, yy, iw, "Bluetooth", if st.bt { "Включён" } else { "Выключен" }, st.bt, Act::Bt);
                self.hline(pm, ix, yy, iw, BORDER);
                self.switch_row(pm, ix, yy, iw, "Фонарик", "Вспышка камеры", st.torch, Act::Torch);
                y += h + 14.0;

                let h = 68.0 + 2.0 * 74.0 + 58.0 + 6.0;
                let (bv, vv) = match self.drag {
                    Some((Act::Bright, v)) => (v, st.volume),
                    Some((Act::Volume, v)) => (st.bright, v),
                    _ => (st.bright, st.volume),
                };
                let mut yy = self.card(pm, x0, y, w0, h, "Экран и звук", "Тяните бегунок");
                yy = self.slider_row(pm, ix, yy, iw, "Яркость", bv, Act::Bright);
                yy = self.slider_row(pm, ix, yy, iw, "Громкость", vv, Act::Volume);
                self.hline(pm, ix, yy - 4.0, iw, BORDER);
                self.switch_row(pm, ix, yy - 4.0, iw, "Без звука", "Динамик и уведомления", st.muted, Act::Mute);
            }
            1 => {
                let row = 60.0;
                let n = self.apps.len();
                let h = 68.0 + n as f32 * row + 8.0;
                let view = lh - top - 8.0;
                self.max_scroll = (h + 8.0 - view).max(0.0);
                self.scroll = self.scroll.clamp(0.0, self.max_scroll);
                let mut yy = self.card(pm, x0, y, w0, h, "Приложения", &format!("Установлено: {n}"));
                let names: Vec<String> = self.apps.iter().map(|a| a.name.clone()).collect();
                for (i, name) in names.iter().enumerate() {
                    if yy + row > top && yy < lh {
                        let act = Act::Launch(i);
                        if self.pressed == Some(act) {
                            self.fill(pm, ix - 8.0, yy + 2.0, iw + 16.0, row - 4.0, RADIUS, MUTED);
                        }
                        if i > 0 {
                            self.hline(pm, ix + 52.0, yy, iw - 52.0, BORDER);
                        }
                        let cy = yy + row / 2.0;
                        self.fill(pm, ix, cy - 20.0, 40.0, 40.0, RADIUS, MUTED);
                        let letter: String = name.chars().next().unwrap_or('?').to_uppercase().collect();
                        self.text_center(pm, ix + 20.0, cy, &letter, 17.0, true, FG);
                        let nm = self.fit(name, 15.0, true, iw - 80.0);
                        self.text(pm, ix + 54.0, cy, &nm, 15.0, true, FG);
                        self.text_right(pm, ix + iw, cy, "›", 22.0, false, MUTED_FG);
                        self.hit_add(ix - 8.0, yy, iw + 16.0, row, act);
                    }
                    yy += row;
                }
                if self.max_scroll > 0.0 {
                    let track = view - 16.0;
                    let bar = (track * view / (view + self.max_scroll)).max(32.0);
                    let by = top + 8.0 + (track - bar) * self.scroll / self.max_scroll;
                    self.fill(pm, lw - 6.0, by, 3.0, bar, 1.5, [0x52; 3]);
                }
            }
            _ => {
                let rows = [
                    ("Батарея", bat.clone()),
                    ("Память", st.mem.clone()),
                    ("Время работы", st.uptime.clone()),
                    ("Сеть", if st.operator.is_empty() { "—".into() } else { st.operator.clone() }),
                    ("Wi-Fi", if st.wifi_ssid.is_empty() { "—".into() } else { st.wifi_ssid.clone() }),
                ];
                let h = 68.0 + rows.len() as f32 * 44.0 + 8.0;
                let mut yy = self.card(pm, x0, y, w0, h, "Устройство", "Meizu Note 9 · Arch Linux ARM");
                for (i, (k, v)) in rows.iter().enumerate() {
                    if i > 0 {
                        self.hline(pm, ix, yy, iw, BORDER);
                    }
                    self.text(pm, ix, yy + 22.0, k, 14.0, false, MUTED_FG);
                    let v = self.fit(v, 14.0, true, iw * 0.6);
                    self.text_right(pm, ix + iw, yy + 22.0, &v, 14.0, true, FG);
                    yy += 44.0;
                }
                y += h + 14.0;

                let h = 68.0 + 3.0 * 54.0 + 8.0;
                let r = self.armed == Some(Act::Reboot);
                let p = self.armed == Some(Act::Poweroff);
                let desc = if r || p { "Нажмите ещё раз для подтверждения" } else { "Управление питанием" };
                let mut yy = self.card(pm, x0, y, w0, h, "Питание", desc);
                yy = self.button(pm, ix, yy, iw, "Заблокировать", 1, Act::Lock);
                yy = self.button(pm, ix, yy, iw, if r { "Точно перезагрузить?" } else { "Перезагрузить" }, if r { 2 } else { 0 }, Act::Reboot);
                self.button(pm, ix, yy, iw, if p { "Точно выключить?" } else { "Выключить" }, if p { 2 } else { 0 }, Act::Poweroff);
            }
        }

        // ---- шапка поверх содержимого ----
        self.clip_top = 0.0;
        if let Some(r) = Rect::from_xywh(0.0, 0.0, lw * self.s, (top * self.s).round()) {
            pm.fill_rect(r, &Self::paint(BG), Transform::identity(), None);
        }
        let net = if st.wifi_ssid.is_empty() { "нет сети".to_string() } else { st.wifi_ssid.clone() };
        self.text(pm, x0, 34.0, &sys::clock(), 28.0, true, FG);
        let info = self.fit(&format!("{bat} · {net}"), 14.0, false, w0 - 100.0);
        self.text_right(pm, x0 + w0, 36.0, &info, 14.0, false, MUTED_FG);

        // вкладки: «утопленная» плашка, активная — светлее
        let (ty, th) = (68.0, 44.0);
        self.fill(pm, x0, ty, w0, th, RADIUS, MUTED);
        let tabw = (w0 - 8.0) / TABS.len() as f32;
        for (i, t) in TABS.iter().enumerate() {
            let tx = x0 + 4.0 + i as f32 * tabw;
            let on = self.tab == i;
            if on {
                self.fill(pm, tx, ty + 4.0, tabw, th - 8.0, RADIUS - 3.0, BG);
                self.outline(pm, tx, ty + 4.0, tabw, th - 8.0, RADIUS - 3.0, BORDER);
            }
            self.text_center(pm, tx + tabw / 2.0, ty + th / 2.0, t, 14.0, true, if on { FG } else { MUTED_FG });
            self.hit_add(tx, ty - 6.0, tabw, th + 12.0, Act::Tab(i));
        }
    }
}
