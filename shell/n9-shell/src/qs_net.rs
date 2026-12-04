// КОНТРАКТ (не менять сигнатуры): tiles, on_tap, poll, toggle_wifi, toggle_wwan, toggle_airplane.
// Плитки: Wi-Fi (ord 0), «Моб. данные» (1), режим полёта (3).
// Короткое нажатие Wi-Fi обрабатывает qs_menu (здесь только toggle_wifi).
// Длинное нажатие: network / mobile — страница уже в shade::page_for.
// ModemManager не выключать. Самолёт — только nmcli radio + bluetoothctl через Action::SetAirplane.
// Режим полёта — явный State::airplane, не вывод из «все радио выключены».
use super::shade::{self, TileSpec};
use super::{Action, Shell, Tile};

#[derive(Default)]
pub(super) struct State {
    /// Подсказка меню: идёт ли поиск сетей (рисует qs_menu).
    pub scanning: bool,
    /// Явный режим полёта. Default false: выключенное радио само по себе — не полёт.
    pub airplane: bool,
}

pub(super) fn tiles(shell: &Shell) -> Vec<TileSpec> {
    let st = &shell.st;
    let air = shell.net.airplane;
    let ssid = if !st.wifi {
        "Выкл".to_string()
    } else if st.wifi_ssid.is_empty() {
        "Вкл".to_string()
    } else {
        st.wifi_ssid.clone()
    };
    let mobile = if !st.wwan {
        "Выкл".into()
    } else if st.operator.is_empty() {
        "Вкл".into()
    } else {
        st.operator.clone()
    };
    vec![
        shade::spec(0, Tile::Wifi, if st.wifi { "network-wireless" } else { "network-wireless-disconnected" }, "Wi-Fi", ssid, st.wifi, true),
        shade::spec(1, Tile::Mobile, "network-modem", "Моб. данные", mobile, st.wwan, true),
        shade::spec(
            3,
            Tile::Airplane,
            if air { "network-flightmode-on" } else { "network-flightmode-off" },
            "Режим полёта",
            onoff(air),
            air,
            true,
        ),
    ]
}

pub(super) fn on_tap(shell: &mut Shell, id: Tile) -> bool {
    match id {
        Tile::Mobile => {
            toggle_wwan(shell);
            true
        }
        Tile::Airplane => {
            toggle_airplane(shell);
            true
        }
        _ => false,
    }
}

pub(super) fn toggle_wifi(shell: &mut Shell) {
    shell.st.wifi = !shell.st.wifi;
    if shell.st.wifi {
        // Включение одного радио снимает полёт и не поднимает остальные.
        shell.net.airplane = false;
    } else {
        shell.st.wifi_ssid.clear();
    }
    shell.actions.push(Action::SetWifi(shell.st.wifi));
}

pub(super) fn toggle_wwan(shell: &mut Shell) {
    shell.st.wwan = !shell.st.wwan;
    if shell.st.wwan {
        shell.net.airplane = false;
    }
    shell.actions.push(Action::SetWwan(shell.st.wwan));
}

/// Включение запоминает радио и гасит его. Выключение возвращает снимок, а не дефолт Shell.
pub(super) fn toggle_airplane(shell: &mut Shell) {
    let enable = !shell.net.airplane;
    if enable {
        shell.pre_air = (shell.st.wifi, shell.st.wwan, shell.st.bt);
    }
    shell.net.airplane = enable;
    let (w, m, b) = shell.pre_air;
    shell.st.wifi = !enable && w;
    shell.st.wwan = !enable && m;
    shell.st.bt = !enable && b;
    if !shell.st.wifi {
        shell.st.wifi_ssid.clear();
    }
    shell.actions.push(Action::SetAirplane(enable, w, m, b));
}

pub(super) fn poll(_shell: &mut Shell) -> bool {
    false
}

fn onoff(b: bool) -> String {
    if b { "Вкл".into() } else { "Выкл".into() }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn sh() -> Shell {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        s.st.wifi = true;
        s.st.wwan = true;
        s.st.bt = false;
        s.st.wifi_ssid = "Home".into();
        s
    }

    fn sub(s: &Shell, id: Tile) -> (String, bool) {
        let t = tiles(s).into_iter().find(|t| t.id == id).unwrap();
        (t.sub, t.on)
    }

    #[test]
    fn airplane_remembers_radios_and_restores() {
        let mut s = sh();
        assert!(on_tap(&mut s, Tile::Airplane));
        assert!(s.net.airplane);
        assert!(!s.st.wifi && !s.st.wwan && !s.st.bt);
        let a = s.take_actions();
        assert!(matches!(a.last(), Some(Action::SetAirplane(true, true, true, false))), "{a:?}");
        assert!(on_tap(&mut s, Tile::Airplane));
        assert!(!s.net.airplane);
        assert!(s.st.wifi && s.st.wwan && !s.st.bt);
        let a = s.take_actions();
        assert!(matches!(a.last(), Some(Action::SetAirplane(false, true, true, false))), "{a:?}");
    }

    #[test]
    fn airplane_off_with_radios_off_does_not_restore() {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        s.st.wifi = false;
        s.st.wwan = false;
        s.st.bt = false;
        s.net.airplane = false;
        let air = tiles(&s).into_iter().find(|t| t.id == Tile::Airplane).unwrap();
        assert!(!air.on && air.sub == "Выкл" && air.icon == "network-flightmode-off");
        assert!(on_tap(&mut s, Tile::Airplane));
        assert!(s.net.airplane);
        assert!(!s.st.wifi && !s.st.wwan && !s.st.bt);
        let a = s.take_actions();
        assert!(matches!(a.last(), Some(Action::SetAirplane(true, false, false, false))), "{a:?}");
        let air = tiles(&s).into_iter().find(|t| t.id == Tile::Airplane).unwrap();
        assert!(air.on && air.sub == "Вкл" && air.icon == "network-flightmode-on");
        assert!(on_tap(&mut s, Tile::Airplane));
        assert!(!s.net.airplane);
        assert!(!s.st.wifi && !s.st.wwan && !s.st.bt);
        let a = s.take_actions();
        assert!(matches!(a.last(), Some(Action::SetAirplane(false, false, false, false))), "{a:?}");
    }

    #[test]
    fn wifi_tile_does_not_toggle_here() {
        let mut s = sh();
        assert!(!on_tap(&mut s, Tile::Wifi));
        assert!(s.st.wifi);
    }

    #[test]
    fn mobile_tap_toggles_wwan() {
        let mut s = sh();
        assert!(on_tap(&mut s, Tile::Mobile));
        assert!(!s.st.wwan && !s.net.airplane);
        let a = s.take_actions();
        assert!(matches!(a.last(), Some(Action::SetWwan(false))), "{a:?}");
        assert!(on_tap(&mut s, Tile::Mobile));
        assert!(s.st.wwan);
        let a = s.take_actions();
        assert!(matches!(a.last(), Some(Action::SetWwan(true))), "{a:?}");
    }

    #[test]
    fn subtitles_ru_keep_real_names() {
        let mut s = sh();
        s.st.operator = "MTS RUS".into();
        assert_eq!(tiles(&s).iter().map(|t| t.ord).collect::<Vec<_>>(), vec![0, 1, 3]);
        let mobile = tiles(&s).into_iter().find(|t| t.id == Tile::Mobile).unwrap();
        assert_eq!(mobile.title, "Моб. данные");
        assert!(!mobile.title.contains("Недоступно"));
        assert_eq!(sub(&s, Tile::Wifi), ("Home".into(), true));
        assert_eq!(sub(&s, Tile::Mobile), ("MTS RUS".into(), true));
        assert_eq!(sub(&s, Tile::Airplane), ("Выкл".into(), false));
        s.st.wifi_ssid.clear();
        s.st.operator.clear();
        assert_eq!(sub(&s, Tile::Wifi), ("Вкл".into(), true));
        assert_eq!(sub(&s, Tile::Mobile), ("Вкл".into(), true));
        s.st.wifi = false;
        s.st.wwan = false;
        assert_eq!(sub(&s, Tile::Wifi), ("Выкл".into(), false));
        assert_eq!(sub(&s, Tile::Mobile), ("Выкл".into(), false));
        assert_ne!(sub(&s, Tile::Wifi).0, "Home");
    }

    #[test]
    fn turning_radio_on_clears_airplane() {
        let mut s = sh();
        toggle_wifi(&mut s);
        assert!(!s.st.wifi && !s.net.airplane);
        assert_eq!(sub(&s, Tile::Airplane), ("Выкл".into(), false));
        toggle_wifi(&mut s);
        assert!(on_tap(&mut s, Tile::Airplane));
        assert!(s.net.airplane && !s.st.wifi && !s.st.wwan && !s.st.bt);
        toggle_wifi(&mut s);
        assert!(s.st.wifi && !s.net.airplane && !s.st.wwan && !s.st.bt);
        assert_eq!(sub(&s, Tile::Wifi).0, "Вкл");
        assert!(on_tap(&mut s, Tile::Airplane));
        assert!(s.net.airplane && !s.st.wifi);
        toggle_wwan(&mut s);
        assert!(s.st.wwan && !s.net.airplane && !s.st.wifi && !s.st.bt);
        toggle_wwan(&mut s);
        assert!(!s.st.wwan && !s.net.airplane);
    }
}
