// Отрисовка экрана блокировки: затемнённые обои, светлые часы, уведомления,
// плеер, ярлыки камеры и фонарика, статус справа от капли, светлая PIN-панель Breeze.
// Рисуем только через n9_gfx::Canvas (один и тот же код для shm/CPU и для GPU-записи команд).
use crate::dbus::Card;
use crate::pin::{self, Key, PinState};
use n9_gfx::icons::names as ic;
use n9_gfx::{Align, Canvas, Color, Rect, TextStyle, Weight};
use tiny_skia::{FilterQuality, Paint, Pixmap, PixmapPaint, Transform};

// Часы и подписи на затемнённых обоях — светлые.
const TEXT: Color = Color::hex(0xe3e2e6);
const TEXT2: Color = Color::hex(0xc4c6d0);

// Светлая Breeze: лист #eff0f1, кнопки и карточки #fcfcfc, текст #232629.
const INK: Color = Color::hex(0x232629);
const PAPER: Color = Color::hex(0xfcfcfc);
const PANEL: Color = Color::hex(0xeff0f1);
const ACCENT: Color = Color::hex(0x3daee9);
const ACCENT_DOWN: Color = Color::hex(0x2a94c7);
const PRESS: Color = Color::hex(0xb3dcf4);
const LINK: Color = Color::hex(0x1d99f3);
const NEG: Color = Color::hex(0xda4453);
const MUTED: Color = Color::hex(0x7f8c8d);
const HAIR: Color = Color::hex(0xbdc3c7);
const WHITE: Color = Color::hex(0xffffff);
const OK_MUTED: Color = Color::hex(0xe4e6e8);

const ICON_LOCK: char = '\u{e897}';
const ICON_UP: char = '\u{e316}';
const ICON_BACK: char = '\u{e14a}';
const ICON_CHECK: char = '\u{e5ca}';
const ICON_CALL: char = '\u{e0b0}';
const ICON_NOTIF: char = '\u{e7f4}';

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tm {
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
    pub wday: u32, // 0 = воскресенье
    pub mday: u32,
    pub mon: u32, // 0..11
}

impl Tm {
    pub fn now() -> Tm {
        unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&t, &mut tm);
            Tm { hour: tm.tm_hour as u32, min: tm.tm_min as u32, sec: tm.tm_sec as u32, wday: tm.tm_wday as u32, mday: tm.tm_mday as u32, mon: tm.tm_mon as u32 }
        }
    }
}

pub fn date_string(t: &Tm) -> String {
    const WD: [&str; 7] = ["Вс", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"];
    const MON: [&str; 12] = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
    format!("{}, {} {}", WD[(t.wday % 7) as usize], t.mday, MON[(t.mon % 12) as usize])
}

pub fn notif_count_string(n: usize) -> String {
    let w = if n % 100 / 10 == 1 {
        "уведомлений"
    } else {
        match n % 10 {
            1 => "уведомление",
            2..=4 => "уведомления",
            _ => "уведомлений",
        }
    };
    format!("{n} {w}")
}

/// Строка карточки. Тело уведомления сюда не передаётся и не рисуется.
/// `r#private` — флаг карточки: имя `private` в Rust зарезервировано.
/// Приватное, выключенный показ содержимого и пустой summary — «Уведомление».
pub fn notif_line(show_content: bool, r#private: bool, summary: &str) -> String {
    if r#private || !show_content || summary.is_empty() {
        "Уведомление".to_string()
    } else {
        summary.to_string()
    }
}

/// Карточка плеера над ярлыками и подсказкой свайпа.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaPlay {
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

/// Кнопки карточки плеера: предыдущий, пауза/воспроизведение, следующий.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKey {
    Prev,
    Toggle,
    Next,
}

/// Нижние ярлыки экрана часов.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Camera,
    Torch,
}

pub struct Ui {
    wall: Option<String>,
    /// CPU-копия обоев: нужна для shm и для первой загрузки в видеопамять; после загрузки в GPU освобождается.
    bg: Option<(u64, Pixmap)>,
    /// Ключ обоев, закреплённых в видеопамяти.
    pinned: Option<u64>,
    pub notifs: Vec<Card>,
    /// Прогресс панели PIN: 0 — часы, 1 — PIN.
    pub open: f32,
    pub pressed: Option<Key>,
    pub tm: Tm,
    /// N9_LOCK_SHOW_CONTENT=1: на карточке виден summary. Иначе — «Уведомление».
    pub show_content: bool,
    pub media: Option<MediaPlay>,
    /// До этого момента (mono мс) экстренный вызов «взведён»: второе касание звонит. 0 — нет.
    pub emerg_armed_until: u64,
    pub emerg_number: String,
    /// Фонарик включён — ярлык рисуется акцентом и другим глифом.
    pub torch_on: bool,
    /// Процент батареи. -1 — скрыть (нет данных, это не 0%).
    pub battery_pct: i32,
    pub charging: bool,
    /// «4G», «LTE» и т.п. Пустая строка — подпись и сигнал сотовой сети скрыты.
    pub rat_label: String,
    pub signal: u8,
    pub wifi_on: bool,
    /// Уровень Wi-Fi 0..=4: разные глифы, не точка.
    pub wifi_bars: u8,
    /// Зоны кнопок плеера последнего кадра. None — карточка не была нарисована.
    media_zones: [Option<Rect>; 3],
    /// Зоны ярлыков последнего кадра. None — ярлык не был нарисован.
    shortcut_zones: [Option<Rect>; 2],
}

fn st(size: f32, w: Weight, c: Color) -> TextStyle {
    TextStyle::new(size, w, c)
}

const WALLPAPERS: [&str; 3] = [
    "/usr/share/wallpapers/Next/contents/images_dark/1440x2960.png",
    "/usr/share/wallpapers/Next/contents/images_dark/5120x2880.png",
    "/usr/share/wallpapers/Next/contents/images/1440x2960.png",
];

/// Обои «cover» под размер экрана, затемнённые. Нет файла — тёмный градиент.
fn make_bg(path: Option<&str>, pw: u32, ph: u32) -> Pixmap {
    let mut out = Pixmap::new(pw, ph).unwrap();
    let src = path.and_then(|p| std::fs::read(p).ok()).and_then(|b| Pixmap::decode_png(&b).ok());
    match src {
        Some(img) => {
            let k = (pw as f32 / img.width() as f32).max(ph as f32 / img.height() as f32);
            let tx = (pw as f32 - img.width() as f32 * k) / 2.0;
            let ty = (ph as f32 - img.height() as f32 * k) / 2.0;
            let pp = PixmapPaint { quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
            out.draw_pixmap(0, 0, img.as_ref(), &pp, Transform::from_scale(k, k).post_translate(tx, ty), None);
        }
        None => {
            out.fill(tiny_skia::Color::from_rgba8(0x1b, 0x1d, 0x2b, 255));
        }
    }
    if let Some(r) = tiny_skia::Rect::from_xywh(0.0, 0.0, pw as f32, ph as f32) {
        let mut p = Paint::default();
        p.set_color_rgba8(0, 0, 0, 120);
        out.fill_rect(r, &p, Transform::identity(), None);
    }
    out
}

fn bg_key(path: Option<&str>, pw: u32, ph: u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ ((pw as u64) << 32 | ph as u64);
    for b in path.unwrap_or("").bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Сколько карточек и какой высоты влезает в `avail` dp.
/// Сначала ужимаем высоту (до 52), и только потом уменьшаем число. «и ещё» — если осталось место.
fn fit_notifs(n: usize, avail: f32) -> (usize, f32, bool) {
    const GAP: f32 = 8.0;
    const PREF: f32 = 64.0;
    const MIN_H: f32 = 52.0;
    const EXTRA: f32 = 20.0;
    if n == 0 || avail < 40.0 {
        return (0, PREF, false);
    }
    let max_n = n.min(3);
    let mut chosen = 1usize;
    let mut h = avail.min(PREF);
    for count in (1..=max_n).rev() {
        let gaps = (count as f32 - 1.0) * GAP;
        let hh = (avail - gaps) / count as f32;
        if hh >= MIN_H {
            chosen = count;
            h = hh.min(PREF);
            break;
        }
    }
    if n > chosen {
        let gaps = (chosen as f32 - 1.0) * GAP;
        let hh = (avail - EXTRA - gaps) / chosen as f32;
        if hh >= MIN_H {
            return (chosen, hh.min(PREF), true);
        }
    }
    (chosen, h, false)
}

// Капля Note 9: центр верхних 30 dp, ±28 dp, должен остаться пустым.
const NOTCH_HALF: f32 = 28.0;
const NOTCH_TOP: f32 = 30.0;
const STATUS_CY: f32 = 15.0;
const STATUS_H: f32 = 24.0;
const STATUS_RIGHT: f32 = 8.0;
const STATUS_PAD: f32 = 8.0;
const STATUS_GAP: f32 = 4.0;
const STATUS_TEXT: f32 = 13.0;

const MEDIA_BTN: f32 = 48.0;
const MEDIA_BTN_GAP: f32 = 6.0;
const SHORTCUT_W: f32 = 128.0;
const SHORTCUT_H: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatKind {
    Rat,
    Signal,
    Wifi,
    Battery,
    Bolt,
}

struct StatSlot {
    x: f32,
    w: f32,
    kind: StatKind,
}

fn has_any(s: &str, keys: &[&str]) -> bool {
    let l = s.to_lowercase();
    keys.iter().any(|k| l.contains(k))
}

/// Значок карточки по типу приложения. «Прочее» — info, не общий колокольчик.
fn notif_glyph(app: &str) -> char {
    let low = app.to_lowercase();
    // «phone» есть внутри headphone — это не звонок.
    let call = !low.contains("headphone") && has_any(&low, &["dialer", "phone", "call", "звон", "телефон", "telephony"]);
    let message = has_any(
        &low,
        &["sms", "mms", "message", "telegram", "whatsapp", "signal", "matrix", "chat", "messenger", "neochat", "spacebar", "discord", "slack", "element", "mail", "почт", "сообщ"],
    );
    if message {
        ic::CHAT
    } else if call {
        ic::CALL
    } else if has_any(&low, &["calendar", "календар", "korganizer", "kalendar", "merkuro"]) {
        ic::EVENT
    } else if has_any(&low, &["download", "загруз", "transmission", "ktorrent", "qbittorrent"]) {
        ic::DOWNLOAD
    } else {
        ic::INFO
    }
}

fn notif_glyph_for(app: &str, label: &str) -> char {
    let g = notif_glyph(app);
    if g != ic::INFO || label.is_empty() {
        g
    } else {
        notif_glyph(label)
    }
}

/// Wi-Fi 0..=4: signal_wifi_0_bar, wifi_1_bar, wifi_2_bar, network_wifi_3_bar, wifi.
fn wifi_glyph(bars: u8) -> char {
    match bars {
        0 => ic::SIGNAL_WIFI_0_BAR,
        1 => ic::WIFI_1_BAR,
        2 => ic::WIFI_2_BAR,
        3 => ic::NETWORK_WIFI_3_BAR,
        _ => ic::WIFI,
    }
}

fn signal_glyph(signal: u8) -> char {
    match signal {
        0 => ic::SIGNAL_CELLULAR_0_BAR,
        1 => ic::SIGNAL_CELLULAR_ALT_1_BAR,
        2 => ic::SIGNAL_CELLULAR_ALT_2_BAR,
        3 => ic::SIGNAL_CELLULAR_ALT,
        _ => ic::SIGNAL_CELLULAR_4_BAR,
    }
}

/// Уровень заряда, без глифа «батарея заряжается полностью».
fn battery_glyph(pct: i32) -> char {
    match pct {
        ..=0 => ic::BATTERY_0_BAR,
        1..=14 => ic::BATTERY_1_BAR,
        15..=28 => ic::BATTERY_2_BAR,
        29..=42 => ic::BATTERY_3_BAR,
        43..=57 => ic::BATTERY_4_BAR,
        58..=71 => ic::BATTERY_5_BAR,
        72..=90 => ic::BATTERY_6_BAR,
        _ => ic::BATTERY_FULL,
    }
}

/// Слоты справа налево. Всё, что попало бы в каплю на верхних 30 dp, отбрасывается.
fn status_slots(lw: f32, rat_w: f32, wifi: bool, bat: bool, charging: bool) -> Vec<StatSlot> {
    let mut spec: Vec<(StatKind, f32)> = Vec::new();
    if bat && charging {
        spec.push((StatKind::Bolt, 16.0));
    }
    if bat {
        spec.push((StatKind::Battery, 18.0));
    }
    if wifi {
        spec.push((StatKind::Wifi, 18.0));
    }
    if rat_w > 0.0 {
        spec.push((StatKind::Signal, 18.0));
        spec.push((StatKind::Rat, rat_w));
    }
    let limit = lw / 2.0 + NOTCH_HALF + STATUS_PAD;
    let mut right = lw - STATUS_RIGHT - STATUS_PAD;
    let mut out = Vec::new();
    for (kind, w) in spec {
        let x = right - w;
        if x < limit {
            break;
        }
        out.push(StatSlot { x, w, kind });
        right = x - STATUS_GAP;
    }
    out
}

fn status_pill(lw: f32, slots: &[StatSlot]) -> Option<Rect> {
    let min_x = slots.iter().map(|s| s.x).reduce(f32::min)?;
    let left = min_x - STATUS_PAD;
    let right = lw - STATUS_RIGHT;
    let top = STATUS_CY - STATUS_H / 2.0;
    if right <= left || top < 0.0 || top + STATUS_H > NOTCH_TOP {
        return None;
    }
    Some(Rect::new(left, top, right - left, STATUS_H))
}

/// Три зоны ≥ 48×48 у правого края карточки: предыдущий, пауза/воспроизведение, следующий.
fn media_button_rects(card: &Rect) -> [Rect; 3] {
    let bw = MEDIA_BTN;
    let gap = MEDIA_BTN_GAP;
    let total = bw * 3.0 + gap * 2.0;
    let x0 = (card.right() - 8.0 - total).max(card.x);
    let y0 = card.y + ((card.h - bw) * 0.5).max(0.0);
    [Rect::new(x0, y0, bw, bw), Rect::new(x0 + bw + gap, y0, bw, bw), Rect::new(x0 + (bw + gap) * 2.0, y0, bw, bw)]
}

/// Пилюли по нижним бокам, выше подсказки. Узкий кадр ужимает ширину, но не ниже 48.
fn shortcut_rects(lw: f32, hint_icon_top: f32) -> Option<(Rect, Rect)> {
    let top = hint_icon_top - 8.0 - SHORTCUT_H;
    if top < NOTCH_TOP {
        return None;
    }
    let side = 12.0;
    let gap = 16.0;
    let mut w = SHORTCUT_W;
    if side + w + gap + w + side > lw {
        w = ((lw - side * 2.0 - gap) / 2.0).floor();
    }
    if w < 48.0 {
        return None;
    }
    let cam = Rect::new(side, top, w, SHORTCUT_H);
    let torch = Rect::new(lw - side - w, top, w, SHORTCUT_H);
    Some((cam, torch))
}

fn zone_hit<T: Copy>(zones: &[Option<Rect>], keys: &[T], x: f32, y: f32) -> Option<T> {
    zones.iter().zip(keys).find_map(|(z, k)| match z {
        Some(r) if r.contains(x, y) => Some(*k),
        _ => None,
    })
}

impl Ui {
    pub fn new() -> Ui {
        let chosen = std::env::var("HOME").ok().and_then(|h| std::fs::read_to_string(format!("{h}/.config/n9/wallpaper")).ok()).and_then(|t| t.lines().next().map(|l| l.trim().to_string())).filter(|l| !l.is_empty());
        let wall = std::env::var("N9_WALLPAPER").ok().into_iter().chain(chosen).chain(WALLPAPERS.iter().map(|s| s.to_string())).find(|p| std::path::Path::new(p).exists());
        let show_content = std::env::var("N9_LOCK_SHOW_CONTENT").ok().as_deref() == Some("1");
        Ui {
            wall,
            bg: None,
            pinned: None,
            notifs: Vec::new(),
            open: 0.0,
            pressed: None,
            tm: Tm::now(),
            show_content,
            media: None,
            emerg_armed_until: 0,
            emerg_number: crate::dbus::emergency_number(),
            torch_on: false,
            battery_pct: -1,
            charging: false,
            rat_label: String::new(),
            signal: 0,
            wifi_on: false,
            wifi_bars: 0,
            media_zones: [None; 3],
            shortcut_zones: [None; 2],
        }
    }

    /// Обои на весь холст. GPU: один раз в видеопамять (CPU-копия потом не нужна); CPU/shm: кэш Pixmap.
    fn draw_bg(&mut self, c: &mut Canvas) {
        let (pw, ph) = c.size_px();
        let key = bg_key(self.wall.as_deref(), pw, ph);
        if let Some(old) = self.pinned {
            if old != key {
                c.unpin(old);
                self.pinned = None;
            }
        }
        if c.pinned_ready(key) {
            c.blit_pinned_ready(key, 0.0, 0.0);
            return;
        }
        if self.bg.as_ref().map(|b| b.0) != Some(key) {
            self.bg = Some((key, make_bg(self.wall.as_deref(), pw, ph)));
        }
        c.blit_pinned(key, &self.bg.as_ref().unwrap().1, 0.0, 0.0);
        if c.pinned_ready(key) {
            self.pinned = Some(key);
            self.bg = None; // живёт в видеопамяти
        }
    }

    /// Рисует кадр целиком. lw/lh — логический размер (dp).
    pub fn draw(&mut self, c: &mut Canvas, lw: f32, lh: f32, pin: &PinState, now: u64) {
        // Хиты только от того, что реально нарисовано в этом кадре.
        self.media_zones = [None; 3];
        self.shortcut_zones = [None; 2];
        self.draw_bg(c);
        let open = self.open.clamp(0.0, 1.0);

        // Скрим при открытии PIN.
        if open > 0.0 {
            c.rect(c.bounds(), Color::rgba(0, 0, 0, (open * 70.0) as u8));
        }
        if open < 0.999 {
            let a = (1.0 - open * 1.5).clamp(0.0, 1.0);
            if a > 0.0 {
                self.draw_clock(c, lw, lh, -open * 60.0, a);
            }
        }
        if open > 0.001 {
            let a = ((open - 0.15) / 0.85).clamp(0.0, 1.0);
            self.draw_pin(c, lw, lh, (1.0 - open) * 40.0, a, pin, now);
        }
    }

    fn draw_clock(&mut self, c: &mut Canvas, lw: f32, lh: f32, dy: f32, a: f32) {
        let s = c.scale;
        let cx = lw / 2.0;
        let y = |v: f32| v + dy;
        c.icon(ICON_LOCK, cx, y(64.0), 26.0, TEXT.alpha(a));
        // Пилюля статуса привязана к верхнему краю, не к сдвигу часов: капля не едет.
        self.draw_status(c, lw, a);

        // Часы в две строки: часы / минуты. Крупные, светлые, дата по-русски.
        let big = st(150.0, Weight::Light, TEXT.alpha(a));
        let cap = c.digit_height_px(&big) / s;
        let b1 = y(100.0) + cap;
        // -1 px: выравнивание под кадры до перехода на Canvas (shots-cpu-old), там нижние строки на 2 px выше.
        let b2 = b1 + cap + 26.0 - 1.0 / s;
        c.text_base_centered(cx, b1, &format!("{:02}", self.tm.hour), &big);
        c.text_base_centered(cx, b2, &format!("{:02}", self.tm.min), &big);

        let date_base = b2 + 46.0 - 1.0 / s;
        c.text_base_centered(cx, date_base, &date_string(&self.tm), &st(19.0, Weight::Medium, TEXT2.alpha(a)));

        // Подсказка у нижнего края. Ярлыки — над ней по бокам. Плеер и карточки поднимаются, но не на часы.
        let hy = y(lh - 58.0);
        let hint_icon_top = hy - 28.0;
        let date_floor = date_base + 18.0;
        let media_h = 72.0;
        let shortcuts = shortcut_rects(lw, hint_icon_top).filter(|(cam, _)| cam.y >= date_floor);
        let media_top = match &shortcuts {
            Some((cam, _)) => cam.y - 10.0 - media_h,
            None => hint_icon_top - 12.0 - media_h,
        };
        let show_media = self.media.is_some() && media_top >= date_floor;
        let block_bottom = if show_media {
            media_top - 10.0
        } else if let Some((cam, _)) = &shortcuts {
            cam.y - 10.0
        } else {
            hint_icon_top - 12.0
        };

        let n = self.notifs.len();
        let show_content = self.show_content;
        if n > 0 {
            let lbl_y = date_base + 44.0;
            if lbl_y + 6.0 < block_bottom {
                let label = notif_count_string(n);
                let lst = st(14.0, Weight::Medium, TEXT2.alpha(a));
                let tw = c.measure(&label, &lst);
                let total = 22.0 + 6.0 + tw;
                let x0 = cx - total / 2.0;
                c.icon(ICON_NOTIF, x0 + 11.0, lbl_y - 5.0, 20.0, TEXT2.alpha(a));
                c.text_base(x0 + 28.0, lbl_y + 5.0, &label, &lst);

                let cards_top = lbl_y + 22.0;
                let (count, ch, extra) = fit_notifs(n, block_bottom - cards_top);
                let cw = (lw - 32.0).max(0.0);
                let app_st = st(13.0, Weight::Medium, INK.alpha(a));
                let sum_st = st(15.0, Weight::Regular, INK.alpha(a));
                let mut yy = cards_top;
                for (i, card) in self.notifs.iter().take(count).enumerate() {
                    let rad = 16.0_f32.min(ch / 2.0);
                    c.rrect(Rect::new(16.0, yy, cw, ch), rad, PAPER.alpha(a));
                    let mid = yy + ch / 2.0;
                    let ir = (ch * 0.28).clamp(14.0, 18.0);
                    let name = crate::dbus::app_label(&card.app);
                    let glyph = notif_glyph_for(&card.app, &name);
                    c.circle(16.0 + 32.0, mid, ir, ACCENT.alpha(a));
                    c.icon(glyph, 16.0 + 32.0, mid, ir * 1.15, WHITE.alpha(a));
                    let tx = 16.0 + 62.0;
                    let maxw = (cw - 62.0 - 14.0).max(0.0);
                    let app = c.ellipsize(&name, &app_st, maxw);
                    // Тело не показываем: только имя приложения и notif_line.
                    let line = notif_line(show_content, card.private, &card.summary);
                    let sum = c.ellipsize(&line, &sum_st, maxw);
                    if ch >= 60.0 {
                        c.text_top(tx, yy + 11.0, &app, &app_st);
                        c.text_top(tx, yy + 32.0, &sum, &sum_st);
                    } else {
                        c.text_top(tx, yy + 5.0, &app, &app_st);
                        c.text_top(tx, yy + ch - 22.0, &sum, &sum_st);
                    }
                    yy += ch;
                    if i + 1 != count {
                        yy += 8.0;
                    }
                }
                if extra {
                    let rest = n - count;
                    c.text_base_centered(cx, yy + 16.0, &format!("и ещё {rest}"), &st(13.0, Weight::Regular, TEXT2.alpha(a)));
                }
            }
        }

        if show_media {
            let card = Rect::new(16.0, media_top, (lw - 32.0).max(0.0), media_h);
            let zones = media_button_rects(&card);
            if let Some(media) = self.media.as_ref() {
                self.draw_media(c, card, &zones, a, media);
            }
            self.media_zones = zones.map(Some);
        }

        if let Some((cam, torch)) = shortcuts {
            self.draw_shortcut(c, cam, a, Shortcut::Camera);
            self.draw_shortcut(c, torch, a, Shortcut::Torch);
            self.shortcut_zones = [Some(cam), Some(torch)];
        }

        c.icon(ICON_UP, cx, hy - 14.0, 28.0, TEXT2.alpha(a));
        c.text_base_centered(cx, hy + 14.0, "Проведите вверх", &st(14.0, Weight::Regular, TEXT2.alpha(a)));
    }

    /// Карточка плеера: поля 16, высота 72. Справа три кнопки ≥ 48. Пустой исполнитель — только название.
    fn draw_media(&self, c: &mut Canvas, card: Rect, zones: &[Rect; 3], a: f32, media: &MediaPlay) {
        c.rrect(card, 16.0, PAPER.alpha(a));
        let glyphs = [ic::SKIP_PREVIOUS, if media.playing { ic::PAUSE } else { ic::PLAY_ARROW }, ic::SKIP_NEXT];
        for (z, g) in zones.iter().zip(glyphs) {
            c.circle(z.cx(), z.cy(), z.w * 0.5, ACCENT.alpha(a));
            c.icon(g, z.cx(), z.cy(), 26.0, WHITE.alpha(a));
        }
        let text_x = card.x + 16.0;
        let text_w = (zones[0].x - 8.0 - text_x).max(0.0);
        let text_r = Rect::new(text_x, card.y, text_w, card.h);
        let title_st = st(16.0, Weight::Medium, INK.alpha(a));
        if media.artist.is_empty() {
            c.text_in(text_r, &media.title, &title_st, Align::Left);
        } else {
            let art_st = st(14.0, Weight::Regular, MUTED.alpha(a));
            let title = c.ellipsize(&media.title, &title_st, text_w);
            let artist = c.ellipsize(&media.artist, &art_st, text_w);
            c.text_top(text_x, card.y + 16.0, &title, &title_st);
            c.text_top(text_x, card.y + 40.0, &artist, &art_st);
        }
    }

    fn draw_shortcut(&self, c: &mut Canvas, r: Rect, a: f32, kind: Shortcut) {
        let (glyph, label, on) = match kind {
            Shortcut::Camera => (ic::PHOTO_CAMERA, "Камера", false),
            Shortcut::Torch => {
                if self.torch_on {
                    (ic::FLASHLIGHT_ON, "Фонарик", true)
                } else {
                    (ic::FLASHLIGHT_OFF, "Фонарик", false)
                }
            }
        };
        let fill = if on { ACCENT } else { PAPER };
        let fg = if on { WHITE } else { INK };
        c.rrect(r, r.h / 2.0, fill.alpha(a));
        c.icon(glyph, r.x + 26.0, r.cy(), 24.0, fg.alpha(a));
        let text_r = Rect::new(r.x + 44.0, r.y, (r.w - 52.0).max(0.0), r.h);
        c.text_in(text_r, label, &st(14.0, Weight::Medium, fg.alpha(a)), Align::Left);
    }

    /// Батарея, Wi-Fi и тип сети. Нет данных — пилюлю не рисуем, чтобы пустой кадр не врал.
    fn draw_status(&self, c: &mut Canvas, lw: f32, a: f32) {
        let rat = self.rat_label.trim();
        let rat_w = if rat.is_empty() { 0.0 } else { c.measure(rat, &st(STATUS_TEXT, Weight::Medium, WHITE)) + 1.0 };
        let slots = status_slots(lw, rat_w, self.wifi_on, self.battery_pct >= 0, self.charging);
        let Some(pill) = status_pill(lw, &slots) else { return };
        c.rrect(pill, pill.h / 2.0, Color::hex(0x232629).alpha(0.45 * a));
        let ink = WHITE.alpha(a);
        let cy = pill.cy();
        for s in &slots {
            let cx = s.x + s.w / 2.0;
            match s.kind {
                StatKind::Rat => {
                    c.text_in(Rect::new(s.x, pill.y, s.w, pill.h), rat, &st(STATUS_TEXT, Weight::Medium, ink), Align::Center);
                }
                StatKind::Signal => c.icon(signal_glyph(self.signal), cx, cy, 16.0, ink),
                StatKind::Wifi => c.icon(wifi_glyph(self.wifi_bars), cx, cy, 16.0, ink),
                StatKind::Battery => c.icon(battery_glyph(self.battery_pct), cx, cy, 16.0, ink),
                StatKind::Bolt => c.icon(ic::BOLT, cx, cy, 16.0, ink),
            }
        }
    }

    /// Попадание в кнопки плеера. None, если карточка в этом кадре не нарисована.
    /// Координаты — те же dp, что у нарисованных кругов.
    pub fn media_hit(&self, x: f32, y: f32) -> Option<MediaKey> {
        const KEYS: [MediaKey; 3] = [MediaKey::Prev, MediaKey::Toggle, MediaKey::Next];
        zone_hit(&self.media_zones, &KEYS, x, y)
    }

    /// Попадание в ярлык камеры или фонарика. None, если ярлыки не нарисованы.
    pub fn shortcut_hit(&self, x: f32, y: f32) -> Option<Shortcut> {
        const KEYS: [Shortcut; 2] = [Shortcut::Camera, Shortcut::Torch];
        zone_hit(&self.shortcut_zones, &KEYS, x, y)
    }

    /// Компактные часы и дата над листом PIN (как в Plasma Mobile: время не пропадает
    /// при вводе пароля, над листом не пустая полоса). Рисуются, только если есть место.
    fn draw_pin_clock(&self, c: &mut Canvas, lw: f32, sheet_y: f32, dy: f32, a: f32) {
        let cx = lw / 2.0;
        let big = st(64.0, Weight::Light, TEXT.alpha(a));
        let cap = c.digit_height_px(&big) / c.scale;
        let top = 56.0; // ниже каплеобразного выреза и строки состояния
        let date_h = 34.0;
        if sheet_y - top < cap + date_h + 12.0 {
            return;
        }
        // Блок «время + дата» по центру свободной полосы.
        let block = cap + 14.0 + date_h * 0.5;
        let y0 = top + ((sheet_y - top) - block) * 0.5;
        let base = y0 + cap + dy;
        c.text_base_centered(cx, base, &format!("{:02}:{:02}", self.tm.hour, self.tm.min), &big);
        c.text_base_centered(cx, base + 14.0 + 12.0, &date_string(&self.tm), &st(17.0, Weight::Medium, TEXT2.alpha(a)));
    }

    fn draw_pin(&mut self, c: &mut Canvas, lw: f32, lh: f32, dy: f32, a: f32, pin: &PinState, now: u64) {
        let s = c.scale;
        let cx = lw / 2.0;
        let btns = pin::keypad(lw, lh, pin.entry());
        let row0 = btns.iter().find(|b| b.key == Key::Digit(1)).map(|b| b.cy).unwrap_or(400.0);
        let shaking = pin.shake_active(now);
        let blocked = pin.blocked(now);
        let err = shaking || blocked;
        let password = pin.entry() == pin::Entry::Password;
        let dot_col = if err { NEG } else { INK };

        // Пилюлю режима кладёт keypad(); замок ставим над ней, не придумывая ей координаты.
        let lock_y = match btns.iter().find(|b| b.key == Key::Mode) {
            Some(b) => (b.cy - b.h / 2.0 - 24.0).max(40.0),
            None => (row0 - 180.0).max(48.0),
        };
        let dots_y = row0 - 96.0;
        let shake = pin.shake_offset(now, 14.0);
        let field_half = if password { 24.0 } else { 10.0 };

        let mut content_top = lock_y - 14.0;
        content_top = content_top.min(dots_y - field_half);
        for b in &btns {
            content_top = content_top.min(b.cy - b.h * 0.5);
        }
        let sheet_y = (content_top - 22.0 + dy).max(0.0);
        c.rrect_top(Rect::new(0.0, sheet_y, lw, (lh - sheet_y).max(0.0)), 28.0, PANEL.alpha(a));

        self.draw_pin_clock(c, lw, sheet_y, dy, a);

        c.icon(ICON_LOCK, cx, lock_y + dy, 26.0, (if err { NEG } else { MUTED }).alpha(a));

        if password {
            // shown_len — число символов (не байт). На тряске держит длину до очистки.
            let n = pin.shown_len(now);
            let fw = 260.0_f32.min((lw - 32.0).max(0.0));
            let fh = 48.0;
            let fr = Rect::new(cx + shake - fw / 2.0, dots_y - fh / 2.0 + dy, fw, fh);
            c.rrect(fr, 10.0, PAPER.alpha(a));
            let border = if err { NEG } else { HAIR };
            c.stroke_rrect(fr, 10.0, 1.0, border.alpha(a));
            let (txt, col) = if n == 0 {
                ("Пароль".to_string(), MUTED)
            } else {
                ("•".repeat(n), if err { NEG } else { INK })
            };
            let tst = st(if n == 0 { 16.0 } else { 18.0 }, Weight::Regular, col.alpha(a));
            c.text_in(fr.inset_xy(14.0, 0.0), &txt, &tst, Align::Center);
        } else {
            let shown = pin.shown_len(now);
            let n = shown.max(pin::MIN_LEN);
            let pitch = 26.0;
            let x0 = cx + shake - (n as f32 - 1.0) * pitch / 2.0;
            let dy_dots = dots_y + dy;
            for i in 0..n {
                let x = x0 + i as f32 * pitch;
                if i < shown {
                    c.circle(x, dy_dots, 8.0, dot_col.alpha(a));
                } else {
                    c.circle(x, dy_dots, 6.0, HAIR.alpha(a));
                    c.circle(x, dy_dots, 4.2, PANEL.alpha(a));
                }
            }
        }

        let (msg, mc) = if blocked {
            (format!("Повторите через {} с", pin.lockout_secs(now)), NEG)
        } else if shaking {
            let t = if password { "Неверный пароль" } else { "Неверный PIN" };
            (t.to_string(), NEG)
        } else if pin.pending() {
            ("Проверка…".to_string(), MUTED)
        } else {
            let t = if password { "Введите пароль" } else { "Введите PIN" };
            (t.to_string(), INK)
        };
        c.text_base_centered(cx, row0 - 50.0 + dy, &msg, &st(15.0, Weight::Regular, mc.alpha(a)));

        let can_ok = pin.can_submit(now);
        for b in &btns {
            let (bx, by) = (b.cx, b.cy + dy);
            let pressed = self.pressed == Some(b.key);
            match b.key {
                Key::Emergency => {
                    let (w, h) = (b.w, b.h);
                    let r = Rect::new(bx - w / 2.0, by - h / 2.0, w, h);
                    if now < self.emerg_armed_until {
                        // Взведено: красная пилюля, второе касание звонит.
                        c.rrect(r, h / 2.0, NEG.alpha(a));
                        c.icon(ICON_CALL, bx - 74.0, by, 20.0, PAPER.alpha(a));
                        let t = format!("Ещё раз — {}", self.emerg_number);
                        c.text_base_centered(bx + 10.0, by + 5.0, &t, &st(15.0, Weight::Medium, PAPER.alpha(a)));
                    } else {
                        c.rrect(r, h / 2.0, (if pressed { PRESS } else { PAPER }).alpha(a));
                        c.stroke_rrect(r, h / 2.0, 1.0, NEG.alpha(0.55 * a));
                        c.icon(ICON_CALL, bx - 74.0, by, 20.0, NEG.alpha(a));
                        c.text_base_centered(bx + 10.0, by + 5.0, "Экстренный вызов", &st(15.0, Weight::Medium, NEG.alpha(a)));
                    }
                }
                Key::Mode => {
                    // 128×36 задаёт keypad(); центр — b.cx/b.cy, не своя раскладка.
                    let (w, h) = (b.w, b.h);
                    let r = Rect::new(bx - w / 2.0, by - h / 2.0, w, h);
                    c.rrect(r, h / 2.0, (if pressed { PRESS } else { PAPER }).alpha(a));
                    c.stroke_rrect(r, h / 2.0, 1.0, HAIR.alpha(a));
                    let label = if password { "PIN" } else { "Пароль" };
                    c.text_in(r, label, &st(15.0, Weight::Medium, LINK.alpha(a)), Align::Center);
                }
                Key::Digit(d) => {
                    c.circle(bx, by, pin::KEY_R, HAIR.alpha(a));
                    let fill = if pressed { PRESS } else { PAPER };
                    c.circle(bx, by, pin::KEY_R - 1.25, fill.alpha(a));
                    let dst = st(32.0, Weight::Regular, INK.alpha(a));
                    let cap = c.digit_height_px(&dst) / s;
                    c.text_base_centered(bx, by + cap / 2.0, &d.to_string(), &dst);
                }
                Key::Back => {
                    if pressed {
                        c.circle(bx, by, pin::KEY_R, PRESS.alpha(a));
                    }
                    let ia = if pin.len() > 0 { a } else { a * 0.35 };
                    c.icon(ICON_BACK, bx, by, 30.0, INK.alpha(ia));
                }
                Key::Ok => {
                    if can_ok {
                        let col = if pressed { ACCENT_DOWN } else { ACCENT };
                        c.circle(bx, by, pin::KEY_R, col.alpha(a));
                        c.icon(ICON_CHECK, bx, by, 32.0, WHITE.alpha(a));
                    } else {
                        c.circle(bx, by, pin::KEY_R, HAIR.alpha(a));
                        c.circle(bx, by, pin::KEY_R - 1.25, OK_MUTED.alpha(a));
                        c.icon(ICON_CHECK, bx, by, 32.0, MUTED.alpha(a));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{
        battery_glyph, media_button_rects, notif_glyph, notif_glyph_for, shortcut_rects, signal_glyph, status_pill, status_slots, wifi_glyph, Rect, StatKind, ICON_NOTIF, NOTCH_HALF,
        NOTCH_TOP, STATUS_TEXT,
    };
    use n9_gfx::icons::names as ic;

    #[test]
    fn plural() {
        assert_eq!(notif_count_string(1), "1 уведомление");
        assert_eq!(notif_count_string(2), "2 уведомления");
        assert_eq!(notif_count_string(5), "5 уведомлений");
        assert_eq!(notif_count_string(11), "11 уведомлений");
        assert_eq!(notif_count_string(21), "21 уведомление");
        assert_eq!(notif_count_string(112), "112 уведомлений");
    }

    #[test]
    fn date() {
        let t = Tm { hour: 9, min: 5, sec: 0, wday: 0, mday: 25, mon: 9 };
        assert_eq!(date_string(&t), "Вс, 25 октября");
    }

    #[test]
    fn notif_line_rules() {
        assert_eq!(notif_line(true, true, "секрет"), "Уведомление");
        assert_eq!(notif_line(false, true, "секрет"), "Уведомление");
        assert_eq!(notif_line(false, false, "Встреча"), "Уведомление");
        assert_eq!(notif_line(true, false, "Встреча с командой"), "Встреча с командой");
        assert_eq!(notif_line(true, false, ""), "Уведомление");
    }

    #[test]
    fn defaults_hide_unknown_status_and_hits() {
        let ui = Ui::new();
        assert!(!ui.torch_on);
        assert_eq!(ui.battery_pct, -1);
        assert!(!ui.charging);
        assert!(ui.rat_label.is_empty());
        assert_eq!(ui.signal, 0);
        assert!(!ui.wifi_on);
        assert_eq!(ui.wifi_bars, 0);
        assert_eq!(ui.media_hit(200.0, 700.0), None);
        assert_eq!(ui.shortcut_hit(20.0, 720.0), None);
        assert!(status_slots(393.0, 0.0, false, false, false).is_empty());
    }

    #[test]
    fn notif_glyphs_differ_by_kind() {
        assert_eq!(notif_glyph("n9-sms"), ic::CHAT);
        assert_eq!(notif_glyph("Telegram"), ic::CHAT);
        assert_eq!(notif_glyph("n9-dialer"), ic::CALL);
        assert_eq!(notif_glyph("Телефон"), ic::CALL);
        assert_eq!(notif_glyph("Календарь"), ic::EVENT);
        assert_eq!(notif_glyph("Загрузки"), ic::DOWNLOAD);
        assert_eq!(notif_glyph("Погода"), ic::INFO);
        assert_ne!(notif_glyph("Погода"), ICON_NOTIF);
        assert_ne!(notif_glyph("n9-sms"), notif_glyph("n9-dialer"));
        assert_ne!(notif_glyph("Календарь"), notif_glyph("Загрузки"));
        assert_eq!(notif_glyph_for("app-id", "Календарь"), ic::EVENT);
        assert_ne!(ic::CHAT, '?');
        assert_ne!(ic::DOWNLOAD, '?');
    }

    #[test]
    fn wifi_and_battery_glyphs_are_distinct() {
        let wifi: Vec<char> = (0..=4).map(wifi_glyph).collect();
        assert!(wifi.windows(2).all(|w| w[0] != w[1]));
        assert_eq!(wifi[0], ic::SIGNAL_WIFI_0_BAR);
        assert_eq!(wifi[1], ic::WIFI_1_BAR);
        assert_eq!(wifi[2], ic::WIFI_2_BAR);
        assert_eq!(wifi[3], ic::NETWORK_WIFI_3_BAR);
        assert_eq!(wifi[4], ic::WIFI);
        assert_eq!(wifi_glyph(9), ic::WIFI);
        for pct in [0, 10, 20, 35, 50, 65, 80, 100] {
            assert_ne!(battery_glyph(pct), ic::BATTERY_CHARGING_FULL);
        }
        assert_ne!(battery_glyph(10), battery_glyph(100));
        assert_ne!(battery_glyph(0), battery_glyph(50));
        assert_eq!(ic::BOLT, '\u{ea0b}');
        assert!(STATUS_TEXT >= 12.0);
        let sig: Vec<char> = (0..=4).map(signal_glyph).collect();
        assert!(sig.windows(2).all(|w| w[0] != w[1]));
    }

    #[test]
    fn media_buttons_are_48_inside_card() {
        let card = Rect::new(16.0, 620.0, 361.0, 72.0);
        let z = media_button_rects(&card);
        for r in &z {
            assert!(r.w >= 48.0 && r.h >= 48.0, "{r:?}");
            assert!(card.contains(r.x + 0.5, r.y + 0.5));
            assert!(card.contains(r.right() - 0.5, r.bottom() - 0.5));
        }
        assert!(z[0].right() <= z[1].x);
        assert!(z[1].right() <= z[2].x);
    }

    #[test]
    fn media_hit_uses_drawn_zones() {
        let mut ui = Ui::new();
        let card = Rect::new(16.0, 600.0, 361.0, 72.0);
        let z = media_button_rects(&card);
        ui.media_zones = z.map(Some);
        assert_eq!(ui.media_hit(z[0].cx(), z[0].cy()), Some(MediaKey::Prev));
        assert_eq!(ui.media_hit(z[1].cx(), z[1].cy()), Some(MediaKey::Toggle));
        assert_eq!(ui.media_hit(z[2].cx(), z[2].cy()), Some(MediaKey::Next));
        assert_eq!(ui.media_hit(card.x + 4.0, card.cy()), None);
        ui.media_zones = [None; 3];
        assert_eq!(ui.media_hit(z[1].cx(), z[1].cy()), None);
    }

    #[test]
    fn shortcuts_sit_above_hint_and_off_notch() {
        let lw = 393.0;
        let lh = 851.0;
        let hy = lh - 58.0;
        let hint_icon_top = hy - 28.0;
        let (cam, torch) = shortcut_rects(lw, hint_icon_top).unwrap();
        assert!(cam.w >= 48.0 && cam.h >= 48.0);
        assert!(torch.w >= 48.0 && torch.h >= 48.0);
        assert!(cam.bottom() <= hint_icon_top - 8.0 + 0.01);
        assert!(torch.bottom() <= hint_icon_top - 8.0 + 0.01);
        assert!(cam.right() < lw / 2.0);
        assert!(torch.x > lw / 2.0);
        assert!(cam.right() + 8.0 <= torch.x);
        let notch = Rect::new(lw / 2.0 - NOTCH_HALF, 0.0, NOTCH_HALF * 2.0, NOTCH_TOP);
        assert!(!cam.intersects(&notch));
        assert!(!torch.intersects(&notch));
        let mut ui = Ui::new();
        ui.shortcut_zones = [Some(cam), Some(torch)];
        assert_eq!(ui.shortcut_hit(cam.cx(), cam.cy()), Some(Shortcut::Camera));
        assert_eq!(ui.shortcut_hit(torch.cx(), torch.cy()), Some(Shortcut::Torch));
        assert_eq!(ui.shortcut_hit(lw / 2.0, hy), None);
    }

    fn notch_of(lw: f32) -> Rect {
        Rect::new(lw / 2.0 - NOTCH_HALF, 0.0, NOTCH_HALF * 2.0, NOTCH_TOP)
    }

    #[test]
    fn status_pill_stays_right_of_notch() {
        for lw in [320.0, 393.0, 480.0] {
            let slots = status_slots(lw, 36.0, true, true, true);
            let pill = status_pill(lw, &slots).unwrap();
            assert!(!pill.intersects(&notch_of(lw)), "{pill:?} lw={lw}");
            assert!(pill.x + 0.01 >= lw / 2.0 + NOTCH_HALF);
            assert!(pill.bottom() <= NOTCH_TOP + 0.01);
            assert!(slots.iter().any(|s| s.kind == StatKind::Battery));
            assert!(slots.iter().any(|s| s.kind == StatKind::Bolt));
            assert!(slots.iter().any(|s| s.kind == StatKind::Wifi));
            assert!(slots.iter().any(|s| s.kind == StatKind::Signal));
        }
        let full = status_slots(393.0, 36.0, true, true, true);
        assert!(full.iter().any(|s| s.kind == StatKind::Rat));
        // Длинная подпись не затаскивает пилюлю в каплю: её просто нет.
        let slots = status_slots(393.0, 400.0, true, true, true);
        let pill = status_pill(393.0, &slots).unwrap();
        assert!(!pill.intersects(&notch_of(393.0)));
        assert!(slots.iter().all(|s| s.kind != StatKind::Rat));
        assert!(status_slots(80.0, 40.0, true, true, true).is_empty());
        let no_charge = status_slots(393.0, 0.0, false, true, false);
        assert!(no_charge.iter().any(|s| s.kind == StatKind::Battery));
        assert!(no_charge.iter().all(|s| s.kind != StatKind::Bolt));
        assert!(status_slots(393.0, 0.0, false, false, true).is_empty());
    }
}
