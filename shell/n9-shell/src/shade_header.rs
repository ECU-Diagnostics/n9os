// КОНТРАКТ: State, Confirm, tiles, draw_top, draw_footer, draw_power, on_tap, on_act, on_power_tap, demo_confirm.
// Шапка: время, дата, индикаторы. В быстрых настройках справа — настройки и питание.
// В шторке уведомлений те же действия крупными кнопками внизу (как в Plasma Mobile).
// Питание: выбор → подтверждение → logind D-Bus. Из тестов и N9_DUMP logind не вызывается.
use super::shade::{self, TileSpec};
use super::{notif_act, Act, Action, Hit, Shell, Tile};
use crate::draw::*;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) enum Confirm {
    #[default]
    None,
    Off,
    Reboot,
    Logout,
}

#[derive(Default)]
pub(super) struct State {
    pub confirm: Confirm,
}

pub(super) fn tiles(_shell: &Shell) -> Vec<TileSpec> {
    Vec::new()
}

pub(super) fn draw_top(shell: &mut Shell, cv: &mut Cv, w: f32, dy: f32) {
    let c = shade::pal(shell);
    super::status_row(cv, &mut shell.r, &shell.st, w - 16.0, 15.0, c.text);
    cv.txt(&mut shell.r.fonts.reg, 16.0, 46.0, 26.0, &shell.time, c.text2, 1.0);
    // Дата не заходит под кнопки: левый край хита питания — w-112.
    cv.txt_fit(&mut shell.r.fonts.reg, 16.0, 68.0, 13.0, &shell.date, (w - 128.0).max(40.0), c.text2, 1.0);
    let n = notif_act::badge_count(shell.notifs.len());
    if n > 0 {
        let t = if n > 9 { "9+".into() } else { n.to_string() };
        let bx = 16.0 + cv.txt_w(&mut shell.r.fonts.reg, 26.0, &shell.time) + 16.0;
        cv.circle(bx, 40.0, 9.0, c.accent, 1.0);
        cv.txt_c(&mut shell.r.fonts.med, bx, 40.0, 10.0, &t, WHITE, 1.0);
    }
    // Хит 48×48, низ y=82 — выше сетки QS_TILES=84. Центры через 56, хиты не пересекаются.
    icon_btn(shell, cv, w - 32.0, 58.0, "settings", Act::SettingsBtn, dy);
    icon_btn(shell, cv, w - 88.0, 58.0, "power_settings_new", Act::PowerBtn, dy);
}

fn icon_btn(shell: &mut Shell, cv: &mut Cv, cx: f32, cy: f32, icon: &str, act: Act, dy: f32) {
    let c = shade::pal(shell);
    cv.circle(cx, cy, 16.0, c.tile, 1.0);
    cv.ico(&mut shell.r.fonts, icon, cx, cy, 18.0, c.text, 1.0);
    shell.hits_shade.push(Hit { x: cx - 24.0, y: cy - 24.0 + dy, w: 48.0, h: 48.0, act });
}

pub(super) fn draw_power(shell: &mut Shell, cv: &mut Cv, w: f32, h: f32) {
    let t = if shell.hdr.confirm != Confirm::None { 1.0 } else { shell.power_t };
    let c = shade::pal(shell);
    cv.rect(0.0, 0.0, w, h, BLACK, SCRIM_A * t);
    shell.hits_shade.clear();
    if shell.hdr.confirm != Confirm::None {
        let (title, sub) = match shell.hdr.confirm {
            Confirm::Off => ("Выключить телефон?", "Сессия завершится"),
            Confirm::Reboot => ("Перезагрузить?", "Несохранённое пропадёт"),
            Confirm::Logout => ("Выйти из сессии?", "Экран вернётся к входу"),
            Confirm::None => ("", ""),
        };
        cv.rr(28.0, h * 0.38, w - 56.0, 168.0, 16.0, c.tile, t);
        cv.txt_c(&mut shell.r.fonts.med, w / 2.0, h * 0.38 + 40.0, 18.0, title, c.text, t);
        cv.txt_c(&mut shell.r.fonts.reg, w / 2.0, h * 0.38 + 68.0, 13.0, sub, c.text2, t);
        let bw = (w - 56.0 - 36.0) / 2.0;
        cv.pill(40.0, h * 0.38 + 100.0, bw, 44.0, c.bg, t);
        cv.txt_c(&mut shell.r.fonts.med, 40.0 + bw / 2.0, h * 0.38 + 122.0, 15.0, "Отмена", c.text, t);
        shell.hits_shade.push(Hit { x: 40.0, y: h * 0.38 + 100.0, w: bw, h: 48.0, act: Act::ConfirmNo });
        cv.pill(52.0 + bw, h * 0.38 + 100.0, bw, 44.0, c.accent, t);
        cv.txt_c(&mut shell.r.fonts.med, 52.0 + bw + bw / 2.0, h * 0.38 + 122.0, 15.0, "Да", WHITE, t);
        shell.hits_shade.push(Hit { x: 52.0 + bw, y: h * 0.38 + 100.0, w: bw, h: 48.0, act: Act::ConfirmYes });
        return;
    }
    let items: [(Act, &str, &str); 3] = [
        (Act::PwOff, "power_settings_new", "Выключить"),
        (Act::PwReboot, "restart_alt", "Перезагрузить"),
        (Act::PwLogout, "logout", "Выход"), // e9ba, MaterialIconsRound.codepoints
    ];
    // Карточка-подложка: плотная, без просвета плиток шторки; подписи лежат только на ней.
    let g = power_geom(w, h);
    let lift = (1.0 - t) * 24.0;
    cv.shadow(g.card[0], g.card[1] + lift, g.card[2], g.card[3], CARD_R, 6.0 * t);
    cv.rr(g.card[0], g.card[1] + lift, g.card[2], g.card[3], CARD_R, c.bg, t);
    for (n, (act, ic, label)) in items.into_iter().enumerate() {
        let cx = g.cols[n];
        let cy = g.btn_cy + lift;
        cv.circle(cx, cy, BTN_R, if n == 0 { POWER_RED } else { c.tile }, t);
        cv.ico(&mut shell.r.fonts, ic, cx, cy, 28.0, if n == 0 { WHITE } else { c.text }, t);
        cv.txt_fit_c(&mut shell.r.fonts.reg, cx, g.label_cy + lift, 13.0, label, g.col_w - 8.0, c.text, t);
        shell.hits_shade.push(Hit { x: cx - g.col_w * 0.5, y: g.card[1] + lift, w: g.col_w, h: g.card[3], act });
    }
}

const POWER_RED: Rgb = [0xda, 0x44, 0x53];
const SCRIM_A: f32 = 0.55;
const CARD_R: f32 = 20.0;
const BTN_R: f32 = 28.0;

pub(super) struct PowerGeom {
    pub card: [f32; 4],
    pub cols: [f32; 3],
    pub col_w: f32,
    pub btn_cy: f32,
    pub label_cy: f32,
}

/// Карточка по центру, три равные колонки; хит колонки = вся высота карточки (>= 48 dp).
pub(super) fn power_geom(w: f32, h: f32) -> PowerGeom {
    let cw = (w - 32.0).max(0.0);
    let ch = 136.0;
    let x = (w - cw) * 0.5;
    let y = h * 0.5 - ch * 0.5;
    let col_w = cw / 3.0;
    PowerGeom {
        card: [x, y, cw, ch],
        cols: [x + col_w * 0.5, x + col_w * 1.5, x + col_w * 2.5],
        col_w,
        btn_cy: y + 16.0 + BTN_R,
        label_cy: y + 16.0 + BTN_R * 2.0 + 22.0,
    }
}

pub(super) fn on_tap(shell: &mut Shell, id: Tile) -> bool {
    match id {
        Tile::Settings => {
            shell.actions.push(Action::Settings);
            shell.close_shade();
            true
        }
        Tile::Power => {
            shell.set_power(true);
            true
        }
        _ => false,
    }
}

pub(super) fn on_act(shell: &mut Shell, act: &Act) -> bool {
    match act {
        Act::SettingsBtn => {
            shell.actions.push(Action::Settings);
            shell.close_shade();
            true
        }
        Act::PowerBtn => {
            shell.hdr.confirm = Confirm::None;
            shell.set_power(true);
            true
        }
        Act::ConfirmYes | Act::ConfirmNo | Act::PwOff | Act::PwReboot | Act::PwLogout | Act::PwLock => false,
        _ => false,
    }
}

pub(super) fn on_power_tap(shell: &mut Shell, act: Option<Act>) {
    if shell.hdr.confirm != Confirm::None {
        match act {
            Some(Act::ConfirmYes) => confirm(shell),
            _ => {
                shell.hdr.confirm = Confirm::None;
            }
        }
        shell.dirty |= super::D_SHADE;
        return;
    }
    match act {
        Some(Act::PwOff) => shell.hdr.confirm = Confirm::Off,
        Some(Act::PwReboot) => shell.hdr.confirm = Confirm::Reboot,
        Some(Act::PwLogout) => shell.hdr.confirm = Confirm::Logout,
        Some(Act::PwLock) => {
            shell.actions.push(Action::Lock);
            shell.set_power(false);
            shell.close_shade();
        }
        _ => shell.set_power(false),
    }
    shell.dirty |= super::D_SHADE;
}

fn confirm(shell: &mut Shell) {
    let which = shell.hdr.confirm;
    shell.hdr.confirm = Confirm::None;
    shell.set_power(false);
    if std::env::var_os("N9_DUMP").is_some() || std::env::var_os("N9_NO_LOGIND").is_some() {
        return;
    }
    match which {
        Confirm::Off => crate::sys::logind_poweroff(),
        Confirm::Reboot => crate::sys::logind_reboot(),
        Confirm::Logout => crate::sys::logind_logout(),
        Confirm::None => {}
    }
}

pub(super) fn demo_confirm(shell: &mut Shell, c: Confirm) {
    shell.shade = 1.0;
    shell.power_t = 1.0;
    shell.hdr.confirm = c;
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{on_act, on_power_tap, power_geom, Confirm};

    fn lum(c: [u8; 3]) -> f32 {
        let f = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
    }
    fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn power_labels_contrast_wcag_aa() {
        for dark in [false, true] {
            let mut s = Shell::new(vec![], &crate::apps::Config::default());
            s.look.dark = dark;
            let c = crate::ui::shade::pal(&s);
            assert!(contrast(c.text, c.bg) >= 7.0, "подпись на карточке dark={dark}");
            assert!(contrast(c.text, c.tile) >= 4.5, "значок на кнопке dark={dark}");
        }
        assert!(contrast([0xff; 3], super::POWER_RED) >= 3.0, "значок на красной кнопке");
    }

    #[test]
    fn power_touch_targets_and_layout() {
        for (w, h) in [(393.0, 816.0), (360.0, 640.0)] {
            let g = power_geom(w, h);
            assert!(g.col_w >= 48.0 && g.card[3] >= 48.0);
            assert!(g.card[0] >= 0.0 && g.card[0] + g.card[2] <= w);
            // подпись «Перезагрузить» на 13 sp (~7 dp/буква) влезает в колонку
            assert!(g.col_w - 8.0 >= 13.0 * 0.55 * 13.0);
            assert!(g.label_cy + 10.0 < g.card[1] + g.card[3]);
        }
    }

    #[test]
    fn power_asks_before_logind() {
        let _hold = crate::sys::EnvTestGuard::acquire();
        std::env::set_var("N9_NO_LOGIND", "1");
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        on_power_tap(&mut s, Some(Act::PwOff));
        assert_eq!(s.hdr.confirm, Confirm::Off);
        assert!(s.take_actions().iter().all(|a| !matches!(a, Action::PowerOff | Action::Reboot)));
        on_power_tap(&mut s, Some(Act::ConfirmNo));
        assert_eq!(s.hdr.confirm, Confirm::None);
        on_power_tap(&mut s, Some(Act::PwReboot));
        on_power_tap(&mut s, Some(Act::ConfirmYes));
        assert_eq!(s.hdr.confirm, Confirm::None);
        assert!(s.take_actions().iter().all(|a| !matches!(a, Action::PowerOff | Action::Reboot)));
        on_power_tap(&mut s, Some(Act::PwLogout));
        on_power_tap(&mut s, None);
        assert_eq!(s.hdr.confirm, Confirm::None);
        on_power_tap(&mut s, Some(Act::PwLock));
        let acts = s.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::Lock)));
        assert!(acts.iter().all(|a| !matches!(a, Action::PowerOff | Action::Reboot)));
        for a in [Act::PwOff, Act::PwReboot, Act::PwLogout, Act::PwLock, Act::ConfirmYes, Act::ConfirmNo] {
            assert!(!on_act(&mut s, &a));
        }
        std::env::remove_var("N9_NO_LOGIND");
    }
}
