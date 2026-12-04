//! Сцены стенда. Ни один готовый клиент (n9-shell/lock/clock/polkit) пока не использует n9-gfx
//! (у них свой tiny-skia-код), поэтому сцены воспроизводят их экраны через публичный API Canvas:
//! те же примитивы, размеры и палитра. Покрытие: clear, rect, rrect(+углы), stroke_rrect, circle, line,
//! blit(alpha), shadow, icon, app_icon, text/text_in/text_wrapped, push_clip/pop_clip (вложенные).
use n9_gfx::icons::names as ic;
use n9_gfx::theme::*;
use n9_gfx::widgets::*;
use n9_gfx::{App, Canvas, Color, Ctx, Event, Gfx, Rect, TextStyle, Align};
use tiny_skia::Pixmap;

pub const NAMES: &[&str] = &["widgets", "lock", "home", "shade", "polkit", "clock", "scroll", "stress"];

pub fn make(name: &str) -> Option<Box<dyn App>> {
    Some(match name {
        "widgets" => Box::new(Widgets::new()),
        "lock" => Box::new(Fn(lock)),
        "home" => Box::new(Fn(home)),
        "shade" => Box::new(Fn(shade)),
        "polkit" => Box::new(Fn(polkit)),
        "clock" => Box::new(Fn(clock)),
        "scroll" => Box::new(Fn(scroll)),
        "stress" => Box::new(Fn(stress)),
        _ => return None,
    })
}

struct Fn(fn(&mut Canvas));
impl App for Fn {
    fn draw(&mut self, c: &mut Canvas, _ctx: &mut Ctx) {
        (self.0)(c)
    }
    fn event(&mut self, _e: Event, _ctx: &mut Ctx) -> bool {
        false
    }
}

fn status_bar(c: &mut Canvas) {
    let w = c.bounds().w;
    let st = TextStyle::medium(12.0, TEXT);
    c.text(16.0, 5.0, "12:34", &st);
    c.icon(ic::WIFI, w - 70.0, 15.0, 16.0, TEXT);
    c.icon(ic::BLUETOOTH, w - 48.0, 15.0, 16.0, TEXT);
    c.rrect(Rect::new(w - 34.0, 10.0, 20.0, 10.0), 3.0, TEXT2);
}

/// Вертикальный «градиент» полосками (как обои n9-lock/n9-shell).
fn wallpaper(c: &mut Canvas) {
    let b = c.bounds();
    let a = Color::hex(0x1b2a4a);
    let z = Color::hex(0x0b0d12);
    let n = 48;
    for i in 0..n {
        let t = i as f32 / (n - 1) as f32;
        c.rect(Rect::new(0.0, b.h * i as f32 / n as f32, b.w, b.h / n as f32 + 1.0), a.mix(z, t));
    }
}

fn lock(c: &mut Canvas) {
    let b = c.bounds();
    wallpaper(c);
    status_bar(c);
    let big = TextStyle::new(FS_DISPLAY, n9_gfx::Weight::Regular, TEXT);
    c.text_in(Rect::new(0.0, 90.0, b.w, 70.0), "12:34", &big, Align::Center);
    c.text_in(Rect::new(0.0, 160.0, b.w, 24.0), "суббота, 25 октября", &TextStyle::regular(FS_BODY_L, TEXT2), Align::Center);
    for i in 0..3 {
        let r = Rect::new(16.0, 260.0 + i as f32 * 92.0, b.w - 32.0, 80.0);
        c.shadow(r, R_L, 4.0);
        c.rrect(r, R_L, SURFACE_HIGH.alpha(0.92));
        c.circle(r.x + 28.0, r.y + 28.0, 14.0, PRIMARY_CONTAINER);
        c.icon([ic::MESSAGE, ic::CALL, ic::ALARM][i], r.x + 28.0, r.y + 28.0, 18.0, ON_PRIMARY_CONTAINER);
        c.text(r.x + 56.0, r.y + 10.0, ["Сообщение", "Пропущенный", "Будильник"][i], &TextStyle::medium(FS_BODY, TEXT));
        c.text_wrapped(Rect::new(r.x + 56.0, r.y + 32.0, r.w - 72.0, 40.0), "Длинный текст уведомления, который переносится на две строки и обрезается многоточием в конце", &TextStyle::regular(FS_BODY, TEXT2), Align::Left, 2);
    }
    // PIN-точки и клавиатура
    for i in 0..4 {
        let x = b.w / 2.0 - 45.0 + i as f32 * 30.0;
        if i < 2 { c.circle(x, 600.0, 7.0, TEXT) } else { c.stroke_rrect(Rect::new(x - 7.0, 593.0, 14.0, 14.0), 7.0, 1.5, OUTLINE) }
    }
    for k in 0..12 {
        let (col, row) = (k % 3, k / 3);
        let cx = b.w / 2.0 + (col as f32 - 1.0) * 84.0;
        let cy = 660.0 + row as f32 * 76.0;
        c.circle(cx, cy, 32.0, SURFACE_HIGH.alpha(0.7));
        let ch = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "", "0", ""][k];
        c.text_in(Rect::new(cx - 30.0, cy - 16.0, 60.0, 32.0), ch, &TextStyle::regular(FS_HEADLINE, TEXT), Align::Center);
    }
    c.icon(ic::BACKSPACE, b.w / 2.0 + 84.0, 660.0 + 3.0 * 76.0, 26.0, TEXT);
}

fn home(c: &mut Canvas) {
    let b = c.bounds();
    wallpaper(c);
    status_bar(c);
    let names = ["org.kde.dolphin", "firefox", "n9-clock", "org.kde.plasma.settings", "calc", "camera"];
    let (cols, rows) = (4, 6);
    let cw = b.w / cols as f32;
    for r in 0..rows {
        for k in 0..cols {
            let cx = cw * (k as f32 + 0.5);
            let y = 70.0 + r as f32 * 96.0;
            let nm = names[(r * cols + k) % names.len()];
            c.app_icon(nm, cx - 28.0, y, 56.0);
            c.text_in(Rect::new(cx - cw / 2.0, y + 58.0, cw, 18.0), &format!("Прил {}", r * cols + k), &TextStyle::regular(FS_CAPTION, TEXT), Align::Center);
        }
    }
    // значок-растр (blit) и поиск-пилюля с тенью
    let mut img = Pixmap::new(96, 96).unwrap();
    for (i, p) in img.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i % 96) as i32 - 48, (i / 96) as i32 - 48);
        let d = ((x * x + y * y) as f32).sqrt();
        let a = ((48.0 - d) * 6.0).clamp(0.0, 255.0) as u8;
        p.copy_from_slice(&[(a as u32 * 200 / 255) as u8, (a as u32 * 120 / 255) as u8, (a as u32 * 40 / 255) as u8, a]);
    }
    c.blit(&img, 20.0, 700.0, 0.8);
    c.blit(&img, 120.0, 700.0, 1.0);
    let dock = Rect::new(16.0, b.h - 150.0, b.w - 32.0, 72.0);
    c.shadow(dock, 36.0, 6.0);
    c.rrect(dock, 36.0, SURFACE_HIGH);
    for k in 0..4 {
        c.app_icon(names[k], dock.x + 20.0 + k as f32 * 82.0, dock.y + 8.0, 56.0);
    }
    let s = Rect::new(16.0, b.h - 64.0, b.w - 32.0, 48.0);
    c.rrect(s, 24.0, SURFACE_HIGHEST);
    c.icon(ic::SEARCH, s.x + 28.0, s.cy(), 22.0, TEXT2);
    c.text(s.x + 52.0, s.y + 12.0, "Поиск приложений", &TextStyle::regular(FS_BODY_L, TEXT2));
    c.rrect(Rect::new(b.w / 2.0 - 60.0, b.h - 8.0, 120.0, 4.0), 2.0, TEXT);
}

fn shade(c: &mut Canvas) {
    let b = c.bounds();
    wallpaper(c);
    c.rect(b, SCRIM);
    let sheet = Rect::new(0.0, 0.0, b.w, 560.0);
    c.shadow(sheet, 28.0, 8.0);
    c.rrect_corners(sheet, [0.0, 0.0, 28.0, 28.0], SURFACE);
    status_bar(c);
    let icons = [ic::WIFI, ic::BLUETOOTH, ic::DO_NOT_DISTURB_ON, ic::SETTINGS, ic::LOCK, ic::ALARM];
    let tw = (b.w - 48.0) / 2.0;
    for i in 0..6 {
        let r = Rect::new(16.0 + (i % 2) as f32 * (tw + 16.0), 50.0 + (i / 2) as f32 * 76.0, tw, 64.0);
        let on = i % 3 == 0;
        c.rrect(r, 32.0, if on { PRIMARY } else { TILE_OFF });
        let fg = if on { ON_PRIMARY } else { TEXT };
        c.icon(icons[i], r.x + 32.0, r.cy(), 24.0, fg);
        c.text(r.x + 60.0, r.y + 10.0, ["Wi-Fi", "Bluetooth", "Не беспокоить", "Настройки", "Блокировка", "Будильник"][i], &TextStyle::medium(FS_BODY, fg));
        c.text(r.x + 60.0, r.y + 32.0, if on { "Включено" } else { "Выключено" }, &TextStyle::regular(FS_CAPTION, fg.alpha(0.8)));
    }
    for (k, v) in [0.62f32, 0.3].iter().enumerate() {
        let r = Rect::new(16.0, 300.0 + k as f32 * 60.0, b.w - 32.0, 44.0);
        c.rrect(r, 22.0, TILE_OFF);
        c.push_clip(r);
        c.rrect(Rect::new(r.x, r.y, r.w * v, r.h), 0.0, PRIMARY);
        c.pop_clip();
        c.icon(ic::BRIGHTNESS_MEDIUM, r.x + 26.0, r.cy(), 22.0, ON_PRIMARY);
    }
    c.stroke_rrect(Rect::new(16.0, 430.0, b.w - 32.0, 56.0), 28.0, 1.5, OUTLINE);
    c.text_in(Rect::new(16.0, 430.0, b.w - 32.0, 56.0), "Outlined", &TextStyle::medium(FS_BODY_L, PRIMARY), Align::Center);
    c.rrect(Rect::new(b.w / 2.0 - 20.0, 530.0, 40.0, 5.0), 2.5, OUTLINE);
}

fn polkit(c: &mut Canvas) {
    let b = c.bounds();
    wallpaper(c);
    c.rect(b, SCRIM);
    let d = Rect::new(24.0, 220.0, b.w - 48.0, 360.0);
    c.shadow(d, R_XL, 10.0);
    c.rrect(d, R_XL, SURFACE_HIGH);
    c.icon(ic::LOCK, d.cx(), d.y + 44.0, 32.0, PRIMARY);
    c.text_in(Rect::new(d.x, d.y + 70.0, d.w, 32.0), "Требуется авторизация", &TextStyle::regular(FS_TITLE, TEXT), Align::Center);
    c.text_wrapped(Rect::new(d.x + 24.0, d.y + 112.0, d.w - 48.0, 80.0), "Приложению требуется доступ к управлению системными службами. Введите PIN-код для подтверждения.", &TextStyle::regular(FS_BODY, TEXT2), Align::Center, 4);
    for i in 0..6 {
        let x = d.cx() - 75.0 + i as f32 * 30.0;
        if i < 3 { c.circle(x, d.y + 230.0, 8.0, PRIMARY) } else { c.circle(x, d.y + 230.0, 8.0, OUTLINE_VARIANT) }
    }
    c.text_in(Rect::new(d.x, d.y + 250.0, d.w, 20.0), "Неверный PIN", &TextStyle::regular(FS_CAPTION, ERROR), Align::Center);
    let bw = (d.w - 56.0) / 2.0;
    c.rrect(Rect::new(d.x + 24.0, d.bottom() - 64.0, bw, 40.0), 20.0, SECONDARY_CONTAINER);
    c.text_in(Rect::new(d.x + 24.0, d.bottom() - 64.0, bw, 40.0), "Отмена", &TextStyle::medium(FS_BODY, ON_SECONDARY_CONTAINER), Align::Center);
    c.rrect(Rect::new(d.x + 32.0 + bw, d.bottom() - 64.0, bw, 40.0), 20.0, PRIMARY);
    c.text_in(Rect::new(d.x + 32.0 + bw, d.bottom() - 64.0, bw, 40.0), "Подтвердить", &TextStyle::medium(FS_BODY, ON_PRIMARY), Align::Center);
}

fn clock(c: &mut Canvas) {
    let b = c.bounds();
    c.clear(BG);
    status_bar(c);
    let (cx, cy, r) = (b.w / 2.0, 250.0, 130.0);
    c.circle(cx, cy, r + 8.0, SURFACE_HIGH);
    c.circle(cx, cy, r, SURFACE);
    for i in 0..60 {
        let a = i as f32 * std::f32::consts::TAU / 60.0;
        let (s, co) = a.sin_cos();
        let (r0, w) = if i % 5 == 0 { (r - 16.0, 2.5) } else { (r - 8.0, 1.0) };
        c.line(cx + s * r0, cy - co * r0, cx + s * (r - 3.0), cy - co * (r - 3.0), w, if i % 5 == 0 { TEXT } else { OUTLINE });
    }
    for (a, l, w, col) in [(1.04f32, 70.0, 5.0, TEXT), (3.6, 100.0, 3.5, TEXT), (5.0, 110.0, 1.5, ERROR)] {
        let (s, co) = a.sin_cos();
        c.line(cx, cy, cx + s * l, cy - co * l, w, col);
    }
    c.circle(cx, cy, 6.0, PRIMARY);
    c.text_in(Rect::new(0.0, 420.0, b.w, 70.0), "00:12:45.3", &TextStyle::regular(FS_DISPLAY * 0.8, TEXT), Align::Center);
    for i in 0..4 {
        let r = Rect::new(16.0, 510.0 + i as f32 * 84.0, b.w - 32.0, 72.0);
        c.rrect(r, R_L, SURFACE_CONTAINER);
        c.text(r.x + 16.0, r.y + 10.0, ["07:30", "08:15", "12:00", "22:45"][i], &TextStyle::regular(FS_HEADLINE, TEXT));
        c.text(r.x + 16.0, r.y + 44.0, "Пн Вт Ср Чт Пт", &TextStyle::regular(FS_CAPTION, TEXT2));
        c.rrect(Rect::new(r.right() - 64.0, r.y + 22.0, 48.0, 28.0), 14.0, if i % 2 == 0 { PRIMARY } else { SURFACE_HIGHEST });
        c.circle(r.right() - if i % 2 == 0 { 28.0 } else { 52.0 }, r.y + 36.0, 10.0, if i % 2 == 0 { ON_PRIMARY } else { OUTLINE });
    }
}

fn scroll(c: &mut Canvas) {
    let b = c.bounds();
    c.clear(BG);
    let view = Rect::new(20.5, 40.3, b.w - 41.0, b.h - 120.7);
    c.push_clip(view);
    for i in 0..40 {
        let r = Rect::new(16.0, 20.0 + i as f32 * 61.7 - 33.0, b.w - 32.0, 56.0);
        if !c.visible(r) { continue; }
        c.rrect(r, R_M, if i % 2 == 0 { SURFACE_CONTAINER } else { SURFACE_HIGH });
        c.circle(r.x + 28.0, r.cy(), 16.0, PRIMARY_CONTAINER);
        c.text(r.x + 56.0, r.y + 10.0, &format!("Элемент списка {i} с длинным названием"), &TextStyle::medium(FS_BODY, TEXT));
        c.text(r.x + 56.0, r.y + 30.0, "подзаголовок мелким шрифтом", &TextStyle::regular(FS_CAPTION, TEXT2));
        c.line(r.x, r.bottom() + 2.0, r.right() - i as f32 * 3.0, r.bottom() + 2.0, 1.0, OUTLINE_VARIANT);
        c.shadow(Rect::new(r.right() - 60.0, r.y + 8.0, 44.0, 40.0), 10.0, 3.0);
    }
    c.push_clip(Rect::new(60.0, 200.0, 220.0, 120.0)); // вложенный клип
    c.rrect(Rect::new(30.0, 180.0, 300.0, 200.0), 40.0, ERROR_CONTAINER);
    c.circle(170.0, 260.0, 90.0, ERROR.alpha(0.6));
    c.text(50.0, 250.0, "Вложенный клип обрезает текст", &TextStyle::regular(FS_BODY_L, TEXT));
    c.pop_clip();
    c.pop_clip();
    c.rect(Rect::new(0.0, b.h - 80.0, b.w, 0.5), OUTLINE_VARIANT);
}

fn stress(c: &mut Canvas) {
    let b = c.bounds();
    c.clear(BG);
    let cols = [PRIMARY, ERROR, SUCCESS, TEXT, OUTLINE, SECONDARY_CONTAINER];
    for i in 0..120 {
        let x = (i % 8) as f32 * 48.0 + 3.3;
        let y = (i / 8) as f32 * 52.0 + 5.7;
        let rad = [(i % 5) as f32 * 4.0, 20.0 - (i % 7) as f32 * 3.0, (i % 3) as f32 * 9.0, 12.0];
        c.rrect_corners(Rect::new(x, y, 44.0 - (i % 4) as f32 * 2.2, 40.0 + (i % 3) as f32), rad, cols[i % 6].alpha(0.35 + (i % 4) as f32 * 0.2));
        c.stroke_rrect(Rect::new(x + 3.0, y + 3.0, 30.0, 26.0), 6.0, 0.75 + (i % 3) as f32, cols[(i + 2) % 6]);
        c.line(x, y, x + 40.0, y + 36.0, 0.8 + (i % 4) as f32, cols[(i + 4) % 6].alpha(0.7));
    }
    let mut y = 6.0 * 52.0 + 130.0;
    for (n, s) in [9.0f32, 10.0, 11.0, 12.0, 13.0, 14.0, 16.0, 18.0, 22.0, 28.0, 36.0].iter().enumerate() {
        c.text(10.0 + (n % 2) as f32 * 0.37, y, "Съешь ещё этих мягких французских булок, 0123456789", &TextStyle::regular(*s, TEXT));
        y += s * 1.5;
    }
    const PROBE: [char; 6] = [ic::WIFI, ic::CALL, ic::SETTINGS, ic::LOCK, ic::ALARM, ic::MESSAGE];
    for k in 0..30 {
        c.icon(PROBE[k % PROBE.len()], 20.0 + (k % 10) as f32 * 36.0, y + 30.0 + (k / 10) as f32 * 36.0, 12.0 + (k as f32) * 0.9, cols[k % 6]);
    }
    let _ = b;
}

struct Widgets {
    top: TopBar,
    tabs: Tabs,
    btns: [Button; 4],
    items: Vec<ListItem>,
    sw: Vec<Switch>,
    s1: Slider,
    s2: Slider,
    field: TextField,
    dialog: Dialog,
}
impl Widgets {
    fn new() -> Self {
        let mut d = Dialog::new("Удалить чат?", "Переписка с абонентом будет удалена без возможности восстановления.", &["Отмена", "Удалить"]);
        let mut ctx = Ctx::new(393.0, 851.0, 2.75);
        d.open(&mut ctx);
        Widgets {
            top: TopBar::new("Виджеты n9-gfx", true).action(ic::SEARCH).action(ic::MORE_VERT),
            tabs: Tabs::new(&[(ic::CALL, "Звонки"), (ic::MESSAGE, "Сообщения"), (ic::ALARM, "Будильник"), (ic::SETTINGS, "Настройки")], 1),
            btns: [
                Button::new("Позвонить", ButtonKind::Filled).with_icon(ic::CALL),
                Button::new("Сообщение", ButtonKind::Tonal),
                Button::new("Отмена", ButtonKind::Outlined),
                Button::new("Текст", ButtonKind::Text),
            ],
            items: vec![
                ListItem::new("Wi-Fi").icon(ic::WIFI).subtitle("Home-5G"),
                ListItem::new("Bluetooth").icon(ic::BLUETOOTH).subtitle("Выключен"),
                ListItem::new("Настройки").app_icon("org.kde.plasma.settings").subtitle("Буква вместо значка"),
            ],
            sw: vec![Switch::new(true), Switch::new(false), Switch::new(true)],
            s1: Slider::new(0.62).with_icon(ic::BRIGHTNESS_MEDIUM),
            s2: Slider::new(0.35).with_icon(ic::VOLUME_DOWN),
            field: TextField::new("Введите номер или имя"),
            dialog: d,
        }
    }
}
impl App for Widgets {
    fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx) {
        let b = c.bounds();
        c.clear(BG);
        let (top, rest) = Rect::new(0.0, 30.0, b.w, b.h - 30.0).split_top(TOPBAR_H);
        let (tabs, _body) = rest.split_bottom(TABS_H);
        self.top.draw(c, ctx, top);
        let mut y = top.bottom() + 8.0;
        let mut x = 16.0;
        for btn in self.btns.iter_mut() {
            let bw = btn.width(c);
            if x + bw > b.w { x = 16.0; y += 48.0; }
            btn.draw(c, ctx, Rect::new(x, y, bw, 40.0));
            x += bw + 8.0;
        }
        y += 56.0;
        let w = b.w - 32.0;
        let ch: f32 = self.items.iter().map(|i| i.height()).sum();
        c.rrect(Rect::new(16.0, y, w, ch), R_XL, SURFACE_CONTAINER);
        for (i, it) in self.items.iter_mut().enumerate() {
            let r = Rect::new(16.0, y, w, it.height());
            let slot = it.draw(c, ctx, r);
            self.sw[i].draw(c, ctx, slot);
            y += r.h;
        }
        y += 16.0;
        self.s1.draw(c, ctx, Rect::new(16.0, y, w, 40.0));
        y += 52.0;
        self.s2.draw(c, ctx, Rect::new(16.0, y, w, 40.0));
        y += 56.0;
        self.field.draw(c, ctx, Rect::new(16.0, y, w, FIELD_H));
        c.rect(Rect::new(0.0, tabs.y - 0.5, b.w, 0.5), OUTLINE_VARIANT);
        self.tabs.draw(c, ctx, tabs);
        self.dialog.draw(c, ctx);
    }
    fn event(&mut self, _e: Event, _ctx: &mut Ctx) -> bool {
        false
    }
}

// --- soak: shade+home на CPU, без GL ---------------------------------------

/// Один холст телефона на все кадры. Не копим pixmap.
const SOAK_W: u32 = 1080;
const SOAK_H: u32 = 2340;
const SOAK_SCALE: f32 = 2.75;
/// Кадры, после которых снимается базовая RSS. Рост считается дальше.
const SOAK_WARMUP: usize = 30;

/// Итог прогона soak. КБ и мс — целые.
pub struct Soak {
    pub n: usize,
    pub rss_kb: u64,
    pub hwm_kb: u64,
    /// RSS в конце минус RSS после первых 30 кадров.
    pub rss_delta_kb: i64,
    pub cpu_ms: u64,
}

/// VmRSS / VmHWM, килобайты. Тот же разбор, что `status_kb` в main.
fn status_kb(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok())))
        .unwrap_or(0)
}

/// utime+stime: поля 14 и 15 `/proc/self/stat`, в тиках ядра.
pub(crate) fn self_cpu_ticks() -> u64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let rest = match s.rfind(')') {
        Some(i) => &s[i + 1..],
        None => return 0,
    };
    let mut it = rest.split_whitespace();
    let utime: u64 = it.nth(11).and_then(|v| v.parse().ok()).unwrap_or(0);
    let stime: u64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    utime.saturating_add(stime)
}

fn clk_tck() -> u64 {
    extern "C" {
        fn sysconf(name: i32) -> i64;
    }
    // Linux: _SC_CLK_TCK == 2. Меньше нуля — вызов не удался, у ядра обычно 100 Гц.
    const SC_CLK_TCK: i32 = 2;
    let v = unsafe { sysconf(SC_CLK_TCK) };
    if v > 0 { v as u64 } else { 100 }
}

pub(crate) fn ticks_to_ms(ticks: u64) -> u64 {
    ticks.saturating_mul(1000) / clk_tck()
}

/// N раз shade и home через CPU-`Canvas`. `N9_GPU` не ставится, GL нет.
/// Кадр — обе сцены на одном буфере. Меньше 30 кадров — весь прогон прогрев, delta = 0.
pub fn soak(n: usize) -> Result<Soak, String> {
    let mut gfx = Gfx::new()?;
    let mut buf = vec![0u8; SOAK_W as usize * SOAK_H as usize * 4];
    let ticks0 = self_cpu_ticks();
    let mut warm: Option<u64> = None;
    for i in 0..n {
        {
            let mut c = Canvas::new(&mut buf, SOAK_W, SOAK_H, SOAK_SCALE, &mut gfx);
            shade(&mut c);
        }
        {
            let mut c = Canvas::new(&mut buf, SOAK_W, SOAK_H, SOAK_SCALE, &mut gfx);
            home(&mut c);
        }
        if i + 1 == SOAK_WARMUP {
            warm = Some(status_kb("VmRSS"));
        }
    }
    let cpu_ms = ticks_to_ms(self_cpu_ticks().saturating_sub(ticks0));
    // Буфер и кэш Gfx живы до снимка: один холст, не тысяча pixmap.
    std::hint::black_box(&buf);
    std::hint::black_box(&gfx);
    let rss_kb = status_kb("VmRSS");
    let hwm_kb = status_kb("VmHWM");
    let base = warm.unwrap_or(rss_kb);
    let rss_delta_kb = rss_kb as i64 - base as i64;
    Ok(Soak { n, rss_kb, hwm_kb, rss_delta_kb, cpu_ms })
}

// --- сцена «панель едет» ---------------------------------------------------
//
// Оба режима (`full` и `damage`) только считают площадь перерисовки и время
// CPU-заглушки. Они не создают EGL и не вызывают `n9_gpu::Gpu`, `Cmd` и
// `n9_gpu::present::Offscreen`. Готового offscreen-пути n9-gpu в bench нет,
// публичный контекст (`GpuCtx::new_offscreen` + FBO) для самодостаточного TSV
// не нужен: стенд печатает кадры и без GL.
// `N9_BENCH_SLIDE` распознаётся и не включает рисование (строка в stderr).
//
// Реально рисует GPU только `n9-bench render` / `run` через n9-gfx
// (`N9_GPU=1` — GPU, `N9_GPU=0` — CPU tiny-skia). Сцена slide в `NAMES` не входит.

/// Экран телефона, px.
pub const SLIDE_W: u32 = 1080;
/// Экран телефона, px.
pub const SLIDE_H: u32 = 2340;
/// Непрозрачная панель на тёмном/прозрачном фоне, px.
pub const SLIDE_PANEL_H: u32 = 1400;
/// Сдвиг панели за кадр, px (знак не важен: берётся модуль).
pub const SLIDE_DY: i32 = 40;
pub const SLIDE_FRAMES: usize = 30;
/// Шов старого и нового положения, рядов.
const EDGE_ROWS: u64 = 1;

/// Как считать пиксели кадра slide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideMode {
    /// Весь буфер каждый кадр — как оболочка сейчас. Площадь, не GL.
    Full,
    /// Только полоса сдвига. Площадь, не GL.
    Damage,
}

pub fn parse_slide_mode(s: &str) -> Option<SlideMode> {
    match s {
        "full" | "--full" | "slide-full" => Some(SlideMode::Full),
        "damage" | "--damage" | "slide-damage" => Some(SlideMode::Damage),
        _ => None,
    }
}

pub fn slide_scene(mode: SlideMode) -> &'static str {
    match mode {
        SlideMode::Full => "slide-full",
        SlideMode::Damage => "slide-damage",
    }
}

/// Площадь всего буфера. Режим `full`.
pub fn full_pixels(w: u32, h: u32) -> u64 {
    w as u64 * h as u64
}

/// Пиксели полосы сдвига непрозрачной панели. Режим `damage`.
///
/// Панель шириной `w` и высотой `panel_h` на экране `w`×`h` сдвигается на `dy`.
/// Перекрытие не перерисовывается. Считается полоса `w * |dy|` плюс один ряд
/// края, если старое и новое положения ещё пересекаются (`|dy| < panel_h`).
/// Если сдвиг не меньше высоты панели, полоса не выше самой панели: щель между
/// положениями панелью не была занята. Выше экрана результат не бывает.
/// Это не `w * h` и не площадь объединения целиком (`w * (panel_h + |dy|)`).
pub fn slide_pixels(w: u32, h: u32, panel_h: u32, dy: i32) -> u64 {
    if w == 0 || h == 0 || panel_h == 0 || dy == 0 {
        return 0;
    }
    let w = w as u64;
    let screen = h as u64;
    let panel = (panel_h as u64).min(screen);
    let ady = dy.unsigned_abs() as u64;
    let exposed = ady.min(panel).min(screen);
    let edge = if ady < panel && exposed < screen { EDGE_ROWS } else { 0 };
    w * exposed.saturating_add(edge).min(screen)
}

pub fn frame_pixels(mode: SlideMode, w: u32, h: u32, panel_h: u32, dy: i32) -> u64 {
    match mode {
        SlideMode::Full => full_pixels(w, h),
        SlideMode::Damage => slide_pixels(w, h, panel_h, dy),
    }
}

/// Медиана. Чётная длина — среднее двух центральных. Пустой срез — 0.
pub fn median_ms(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut v = samples.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

/// CPU-заглушка: 4 байта на пиксель в начале буфера. Объём записи, не геометрия
/// полосы и не вызов GL. Нужна, чтобы `damage` был дешевле `full` по времени.
fn cpu_stub_ms(buf: &mut [u8], pixels: u64) -> f64 {
    let n = (pixels as usize).saturating_mul(4).min(buf.len());
    let t = std::time::Instant::now();
    for b in &mut buf[..n] {
        *b = b.wrapping_add(1);
    }
    std::hint::black_box(&buf[..n]);
    t.elapsed().as_secs_f64() * 1e3
}

/// 30 кадров. Stdout: строка кадра `frame_ms\tpixels\tscene`, затем сводка `# ...`.
/// Пиксели `damage` одинаковы на каждом кадре: `slide_pixels` не зависит от номера.
pub fn run_slide(mode: SlideMode) {
    // Считаем площадь. Не рисуем: см. комментарий в начале секции.
    if std::env::var_os("N9_BENCH_SLIDE").is_some() {
        eprintln!("slide: N9_BENCH_SLIDE задан, offscreen n9-gpu не подключён; кадр — площадь и CPU-заглушка, без GL");
    }
    let scene = slide_scene(mode);
    let mut buf = vec![0u8; SLIDE_W as usize * SLIDE_H as usize * 4];
    let mut times = Vec::with_capacity(SLIDE_FRAMES);
    let mut sum_px = 0u64;
    println!("# frame_ms\tpixels\tscene");
    for _ in 0..SLIDE_FRAMES {
        let px = frame_pixels(mode, SLIDE_W, SLIDE_H, SLIDE_PANEL_H, SLIDE_DY);
        let ms = cpu_stub_ms(&mut buf, px);
        times.push(ms);
        sum_px += px;
        println!("{ms:.6}\t{px}\t{scene}");
    }
    let max = times.iter().copied().fold(0.0_f64, f64::max);
    let med = median_ms(&times);
    let avg = sum_px as f64 / SLIDE_FRAMES as f64;
    println!("# median_frame_ms\t{med:.6}");
    println!("# max_frame_ms\t{max:.6}");
    println!("# pixels_sum\t{sum_px}");
    println!("# pixels_per_frame_avg\t{avg:.3}");
}

#[cfg(test)]
mod slide_tests {
    use super::*;

    #[test]
    fn slide_pixels_is_width_times_dy_plus_edge_not_full_frame() {
        let px = slide_pixels(SLIDE_W, SLIDE_H, SLIDE_PANEL_H, SLIDE_DY);
        let edge = SLIDE_W as u64 * EDGE_ROWS;
        assert_eq!(px, SLIDE_W as u64 * SLIDE_DY as u64 + edge);
        assert_eq!(px, 1080 * 41u64);
        assert!(px < full_pixels(SLIDE_W, SLIDE_H));
        assert_ne!(px, full_pixels(SLIDE_W, SLIDE_H));
        // знак сдвига не меняет полосу
        assert_eq!(slide_pixels(SLIDE_W, SLIDE_H, SLIDE_PANEL_H, -SLIDE_DY), px);
    }

    #[test]
    fn slide_pixels_edges() {
        assert_eq!(slide_pixels(1080, 2340, 1400, 0), 0);
        assert_eq!(slide_pixels(0, 2340, 1400, 40), 0);
        assert_eq!(slide_pixels(1080, 0, 1400, 40), 0);
        assert_eq!(slide_pixels(1080, 2340, 0, 40), 0);
        // |dy| >= высоты панели: только сама панель, без щели и без лишнего ряда
        assert_eq!(slide_pixels(1080, 2340, 10, 40), 1080 * 10u64);
        assert_eq!(slide_pixels(1080, 2340, 10, -40), 1080 * 10u64);
        // шов ещё есть, пока сдвиг меньше панели
        assert_eq!(slide_pixels(1080, 2340, 1400, 1399), 1080 * 1400u64);
        // шов упирается в край кадра — не выше экрана
        assert_eq!(slide_pixels(1080, 40, 100, 39), 1080 * 40u64);
        // |dy| больше и панели, и экрана: не выше панели, уже обрезанной экраном
        assert_eq!(slide_pixels(1080, 30, 100, 40), 1080 * 30u64);
        assert!(slide_pixels(1080, 2340, 1400, 40) < 1080 * 2340u64);
    }

    #[test]
    fn damage_frames_cheaper_than_full_redraw() {
        let d = frame_pixels(SlideMode::Damage, SLIDE_W, SLIDE_H, SLIDE_PANEL_H, SLIDE_DY);
        let f = frame_pixels(SlideMode::Full, SLIDE_W, SLIDE_H, SLIDE_PANEL_H, SLIDE_DY);
        assert_eq!(f, 1080 * 2340u64);
        assert_eq!(d, slide_pixels(SLIDE_W, SLIDE_H, SLIDE_PANEL_H, SLIDE_DY));
        let frames = SLIDE_FRAMES as u64;
        assert!(d * frames < f * frames);
        assert_eq!(parse_slide_mode("full"), Some(SlideMode::Full));
        assert_eq!(parse_slide_mode("--damage"), Some(SlideMode::Damage));
        assert_eq!(parse_slide_mode("gpu"), None);
        assert_eq!(slide_scene(SlideMode::Full), "slide-full");
        assert_eq!(slide_scene(SlideMode::Damage), "slide-damage");
    }

    #[test]
    fn median_odd_and_even() {
        assert_eq!(median_ms(&[]), 0.0);
        assert_eq!(median_ms(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median_ms(&[4.0, 1.0, 3.0, 2.0]), 2.5);
    }
}
