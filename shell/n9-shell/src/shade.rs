// Шторка: каркас быстрых настроек и уведомлений (светлый Breeze).
// Плитки, меню, список уведомлений, заголовок и MPRIS — соседние модули ui.
// Жесты открытия/прокрутки остаются в ui.rs: физику не менять.
use super::{qs_cap, qs_dev, qs_extra, qs_look, qs_menu, qs_net, shade_header, Act, Action, Hit, Shell, Tile, D_BAR, D_SHADE};
use super::{mpris, notif, notif_act, shade_vol};
use crate::draw::*;
use std::time::Instant;

pub(super) const PER_PAGE: usize = 15;
pub(super) const COLS: usize = 3;
pub(super) const QS_TILES: f32 = 84.0;
pub(super) const QS_PITCH: f32 = 80.0;
pub(super) const QS_H: f32 = 74.0;
pub(super) const TOG_H: f32 = 44.0;
pub(super) const SL_X: f32 = 46.0;
pub(super) const SL_TOP: f32 = 530.0;
/// Верх списка в листе уведомлений: под шапкой (низ кнопок y=82) и строкой «Уведомления · N» (48 dp).
pub(super) const NOTIF_TOP: f32 = 136.0;
/// Зазор от низа листа до конца списка: полоска-ручка и отступ.
pub(super) const NOTIF_BOTTOM_PAD: f32 = 28.0;

/// Область списка уведомлений в листе высотой `ph`: (верх, низ).
pub(super) fn notif_bounds(ph: f32) -> (f32, f32) {
    (NOTIF_TOP, (ph - NOTIF_BOTTOM_PAD).max(NOTIF_TOP))
}

pub(super) const BZ_BG: Rgb = [0xef, 0xf0, 0xf1];
pub(super) const BZ_TILE: Rgb = [0xfc, 0xfc, 0xfc];
pub(super) const BZ_BORDER: Rgb = [0xd4, 0xd6, 0xd8];
pub(super) const BZ_TEXT: Rgb = [0x23, 0x26, 0x29];
pub(super) const BZ_TEXT2: Rgb = [0x7f, 0x8c, 0x8d];
pub(super) const BZ_ACCENT: Rgb = [0x3d, 0xae, 0xe9];
pub(super) const BZ_ACCENT_D: Rgb = [0x1d, 0x99, 0xf3];
pub(super) const BZ_ON: Rgb = [0xb3, 0xdc, 0xf4];

/// Описание одной плитки. `ord` задаёт порядок в сетке 3×5 (две страницы).
pub(super) struct TileSpec {
    pub ord: u8,
    pub id: Tile,
    pub icon: String,
    pub title: String,
    pub sub: String,
    pub on: bool,
    pub avail: bool,
    /// Короткое нажатие открывает страницу настроек, а не переключает.
    pub tap_detail: bool,
}

pub(super) fn spec(ord: u8, id: Tile, icon: &str, title: &str, sub: impl Into<String>, on: bool, avail: bool) -> TileSpec {
    TileSpec { ord, id, icon: icon.into(), title: title.into(), sub: sub.into(), on, avail, tap_detail: false }
}

impl TileSpec {
    pub(super) fn as_detail(mut self) -> Self {
        self.tap_detail = true;
        self
    }
}

/// Палитра шторки. Тёмный вариант включается плитки «Тёмный режим» (`look.dark`).
pub(super) struct Pal {
    pub bg: Rgb,
    pub tile: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub text2: Rgb,
    pub accent: Rgb,
    pub accent_d: Rgb,
    pub on: Rgb,
}

pub(super) fn pal(shell: &Shell) -> Pal {
    if shell.look.dark {
        Pal {
            bg: [0x23, 0x26, 0x29],
            tile: [0x31, 0x36, 0x3b],
            border: [0x4d, 0x54, 0x5a],
            text: [0xef, 0xf0, 0xf1],
            text2: [0xb0, 0xb6, 0xba],
            accent: BZ_ACCENT,
            accent_d: [0x7e, 0xc8, 0xf0],
            on: [0x2a, 0x4d, 0x66],
        }
    } else {
        Pal { bg: BZ_BG, tile: BZ_TILE, border: BZ_BORDER, text: BZ_TEXT, text2: BZ_TEXT2, accent: BZ_ACCENT, accent_d: BZ_ACCENT_D, on: BZ_ON }
    }
}

/// Страница n9-settings для длинного нажатия. Только имена, которые n9-settings уже понимает.
pub(super) fn page_for(k: Tile) -> Option<&'static str> {
    match k {
        Tile::Wifi | Tile::Hotspot => Some("network"),
        Tile::Mobile => Some("mobile"),
        Tile::Bt => Some("bluetooth"),
        Tile::Mute | Tile::Sound => Some("sound"),
        Tile::Battery => Some("battery"),
        Tile::Theme | Tile::Night | Tile::Rotate | Tile::Scale => Some("display"),
        Tile::Screenshot | Tile::Record | Tile::Torch | Tile::Keyboard | Tile::Location | Tile::Otg | Tile::Caffeine | Tile::Dnd | Tile::Airplane
        | Tile::Lock | Tile::Settings | Tile::Power | Tile::Na(_) => None,
    }
}

pub(super) fn all_tiles(shell: &Shell) -> Vec<TileSpec> {
    let mut v = Vec::with_capacity(24);
    v.extend(qs_net::tiles(shell));
    v.extend(qs_dev::tiles(shell));
    v.extend(qs_cap::tiles(shell));
    v.extend(qs_look::tiles(shell));
    v.extend(qs_extra::tiles(shell));
    v.extend(shade_header::tiles(shell));
    v.sort_by_key(|t| t.ord);
    v
}

pub(super) fn page_count(shell: &Shell) -> usize {
    let n = all_tiles(shell).len().max(1);
    (n + PER_PAGE - 1) / PER_PAGE
}

pub(super) fn on_open(shell: &mut Shell) {
    let _ = on_poll(shell);
}

/// set_status зовётся на каждом витке цикла (60 раз в секунду при анимации/пальце):
/// без ограничения каждый кадр открывал две сессии D-Bus и запускал nmcli/bluetoothctl.
const POLL_EVERY: std::time::Duration = std::time::Duration::from_millis(1000);

thread_local! {
    static LAST_POLL: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

pub(super) fn poll_due(now: Instant) -> bool {
    LAST_POLL.with(|last| {
        let due = last.get().map_or(true, |t| now.saturating_duration_since(t) >= POLL_EVERY);
        if due {
            last.set(Some(now));
        }
        due
    })
}

/// Опрос живого состояния. Модули не блокируют поток и ничего не рисуют.
pub(super) fn on_poll(shell: &mut Shell) -> bool {
    let mut c = false;
    c |= qs_net::poll(shell);
    c |= qs_dev::poll(shell);
    c |= qs_cap::poll(shell);
    c |= qs_look::poll(shell);
    c |= qs_extra::poll(shell);
    // В юнит-тестах нет шины и nmcli: не блокировать cargo test соединением с сессией.
    if !cfg!(test) || std::env::var_os("N9_SHADE_POLL").is_some() {
        c |= qs_menu::poll(shell);
        c |= notif_act::refresh(&mut shell.nact);
        c |= mpris::poll(&mut shell.mpris);
    }
    if c {
        shell.dirty |= D_SHADE | D_BAR;
    }
    c
}

pub(super) fn on_tile(shell: &mut Shell, k: Tile) {
    let handled = if k == Tile::Wifi || k == Tile::Bt {
        qs_menu::on_tile(shell, k)
    } else {
        qs_net::on_tap(shell, k)
            || qs_dev::on_tap(shell, k)
            || qs_cap::on_tap(shell, k)
            || qs_look::on_tap(shell, k)
            || qs_extra::on_tap(shell, k)
            || shade_header::on_tap(shell, k)
    };
    if handled {
        shell.local_set = Instant::now();
        shell.dirty |= D_SHADE | D_BAR;
    }
}

pub(super) fn on_act(shell: &mut Shell, act: &Act) -> bool {
    let hit = shade_header::on_act(shell, act)
        || qs_menu::on_act(shell, act)
        || notif::on_act(shell, act)
        || notif_act::on_act(shell, act)
        || mpris::on_act(shell, act);
    if hit {
        shell.dirty |= D_SHADE;
    }
    hit
}

fn apply_dump(shell: &mut Shell) {
    if std::env::var_os("N9_DUMP").is_none() {
        return;
    }
    if let Ok(t) = std::env::var("N9_TPAGE") {
        if let Ok(n) = t.parse::<usize>() {
            shell.tpage = n;
        }
    }
    let Ok(p) = std::env::var("N9_SHADE_PAGE") else { return };
    match p.as_str() {
        "wifi" => qs_menu::demo(shell, qs_menu::Kind::Wifi),
        "bt" => qs_menu::demo(shell, qs_menu::Kind::Bt),
        "confirm-off" => shade_header::demo_confirm(shell, shade_header::Confirm::Off),
        "confirm-reboot" => shade_header::demo_confirm(shell, shade_header::Confirm::Reboot),
        "confirm-logout" => shade_header::demo_confirm(shell, shade_header::Confirm::Logout),
        "mpris" => {
            shell.shade_kind = super::ShadeKind::Notifs;
            mpris::demo(shell);
        }
        "actions" => notif_act::demo(shell),
        _ => {}
    }
}

/// Лист шторки всегда во весь экран.
pub(super) fn panel_height(_shell: &Shell, screen_h: f32) -> f32 {
    screen_h
}

pub(super) fn draw(shell: &mut Shell, cv: &mut Cv) {
    apply_dump(shell);
    let (w, h) = (cv.w(), cv.h());
    let p = shell.shade;
    shell.hits_shade.clear();
    let c = pal(shell);
    cv.rect(0.0, 0.0, w, h, BLACK, 0.5 * p);
    let dy = -(1.0 - p) * h;
    cv.oy = dy;
    let ph = panel_height(shell, h);
    let panel = [0.0, dy, w, ph];
    cv.rr4(0.0, 0.0, w, ph, [0.0, 0.0, 14.0, 14.0], c.bg, 1.0);
    shade_header::draw_top(shell, cv, w, dy);
    // Плитки и список не торчат ниже скругления. Клип в экранных dp, без oy.
    cv.set_clip(Some(panel));
    if shell.shade_kind == super::ShadeKind::Quick {
        if qs_menu::is_open(&shell.qmenu) {
            qs_menu::draw(shell, cv, w, dy);
        } else {
            draw_tiles(shell, cv, w, dy, ph);
        }
        cv.set_clip(Some(panel));
        shade_vol::draw_all(shell, cv, w, dy);
    } else {
        notif::draw(shell, cv, w, ph, dy);
    }
    cv.set_clip(Some(panel));
    cv.pill(w / 2.0 - 32.0, ph - 14.0, 64.0, 3.0, c.text2, 0.6);
    cv.set_clip(None);
    if shell.power_t > 0.0 || shell.hdr.confirm != shade_header::Confirm::None {
        cv.oy = 0.0;
        shade_header::draw_power(shell, cv, w, h);
    }
    cv.oy = 0.0;
}

fn draw_tiles(shell: &mut Shell, cv: &mut Cv, w: f32, dy: f32, ph: f32) {
    let tiles = all_tiles(shell);
    let c = pal(shell);
    let tw = (w - 24.0 - 2.0 * 6.0) / COLS as f32;
    let pages = page_count(shell);
    let tpage = shell.tpage.min(pages.saturating_sub(1));
    for pg in 0..pages {
        let px = (pg as f32 - tpage as f32) * w + shell.tdx;
        if px <= -w || px >= w {
            continue;
        }
        for (n, spec) in tiles.iter().skip(pg * PER_PAGE).take(PER_PAGE).enumerate() {
            let (col, row) = (n % COLS, n / COLS);
            let (x, y) = (px + 12.0 + col as f32 * (tw + 6.0), QS_TILES + row as f32 * QS_PITCH);
            let (bg, bd) = if spec.on { (c.on, c.accent) } else { (c.tile, c.border) };
            cv.rr(x, y, tw, QS_H, 7.0, bd, 1.0);
            cv.rr(x + 1.0, y + 1.0, tw - 2.0, QS_H - 2.0, 6.0, bg, 1.0);
            if matches!(shell.pressed, Some(Act::Tile(q) | Act::TileDetail(q)) if q == spec.id) {
                cv.rr(x, y, tw, QS_H, 7.0, BLACK, 0.08);
            }
            let a = if spec.avail { 1.0 } else { 0.55 };
            if let Some(ip) = shell.r.icons.path(&spec.icon) {
                cv.app_icon_c(&ip, x + 21.0, y + 20.0, 22.0, a);
            }
            cv.set_clip(Some([x + 1.0, y + dy, tw - 2.0, QS_H]));
            super::tile_text::draw(cv, &shell.r.fonts, x, y, tw, &spec.title, &spec.sub, c.text, c.text2, a);
            cv.set_clip(Some([0.0, dy, w, ph]));
            if spec.avail {
                shell.hits_shade.push(Hit { x, y: y + dy, w: tw, h: QS_H, act: Act::Tile(spec.id) });
                // Wi-Fi и Bluetooth: вся плитка открывает меню; страница настроек — только долгим нажатием.
                let quick_menu = matches!(spec.id, Tile::Wifi | Tile::Bt);
                if !spec.tap_detail && !quick_menu && page_for(spec.id).is_some() {
                    shell.hits_shade.push(Hit { x, y: y + TOG_H + dy, w: tw, h: QS_H - TOG_H, act: Act::TileDetail(spec.id) });
                }
            }
        }
    }
    let dots_y = QS_TILES + 5.0 * QS_PITCH + 10.0;
    if pages > 1 {
        for pg in 0..pages {
            let cx = w / 2.0 + (pg as f32 - (pages as f32 - 1.0) / 2.0) * 16.0;
            cv.circle(cx, dots_y, 3.5, if pg == tpage { c.text2 } else { c.border }, 1.0);
            // Точка маленькая, поле касания — не меньше 48 dp. Ползунок рисуется позже и перехватывает наложение.
            shell.hits_shade.push(Hit { x: cx - 24.0, y: dots_y - 24.0 + dy, w: 48.0, h: 48.0, act: Act::Page(pg) });
        }
    }
}

pub(super) fn push(shell: &mut Shell, a: Action) {
    shell.actions.push(a);
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn shell() -> Shell {
        Shell::new(vec![], &crate::apps::Config::default())
    }

    #[test]
    fn tiles_unique_and_two_pages() {
        let s = shell();
        let t = super::all_tiles(&s);
        assert!(t.len() >= 15, "плиток {} — мало для двух страниц", t.len());
        assert!(super::page_count(&s) >= 2);
        let mut seen = vec![];
        for spec in &t {
            assert!(!seen.contains(&spec.id), "повтор плитки {:?}", spec.id);
            seen.push(spec.id);
        }
    }

    #[test]
    fn sheet_is_always_full_screen_and_fits_layout() {
        let s = shell();
        assert_eq!(super::panel_height(&s, 851.0), 851.0);
        // Заголовок списка уведомлений под кнопками шапки (низ хитов y=82), ползунки под плитками.
        assert!(super::NOTIF_TOP - 48.0 >= 82.0);
        assert!(super::shade_vol::VOLUME_Y + 22.0 < 851.0);
        let (t, b) = super::notif_bounds(851.0);
        assert!(b - t > 150.0, "под список остаётся {}", b - t);
    }

    #[test]
    fn known_settings_pages_only() {
        let ok = ["network", "mobile", "bluetooth", "sound", "battery", "display"];
        for spec in super::all_tiles(&shell()) {
            if let Some(p) = super::page_for(spec.id) {
                assert!(ok.contains(&p), "{p}");
            }
        }
    }
}

#[cfg(test)]
mod poll_rate_tests {
    use super::poll_due;
    use std::time::{Duration, Instant};

    #[test]
    fn shade_poll_is_rate_limited() {
        let t0 = Instant::now();
        assert!(poll_due(t0));
        assert!(!poll_due(t0 + Duration::from_millis(16)));
        assert!(!poll_due(t0 + Duration::from_millis(900)));
        assert!(poll_due(t0 + Duration::from_millis(1000)));
    }
}

#[cfg(test)]
mod c14_tests {
    use super::super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn unfinished_card_swipe_returns_animated() {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        let t0 = Instant::now();
        s.card_dx = (7, 40.0);
        s.card_back = Some((7, Tween::new(40.0, 0.0, 0.18)));
        s.update(t0 + Duration::from_millis(90));
        assert!(s.card_dx.1 > 0.0 && s.card_dx.1 < 40.0, "{:?}", s.card_dx);
        s.update(t0 + Duration::from_millis(400));
        assert_eq!(s.card_dx, (0, 0.0));
        assert!(s.card_back.is_none());
    }
}
