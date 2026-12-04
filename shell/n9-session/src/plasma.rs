//! Остатки Plasma в долгоживущем user-менеджере (Linger=yes) и передача телефонии KDE-демонов.
//!
//! `systemctl restart greetd` завершает сессию логина, но `user@UID` живёт дальше: юниты `plasma-*`
//! (kwin_wayland, plasmashell, kded6 ...) остаются, plasmashell держит `org.freedesktop.Notifications`,
//! а KDE-демоны телефонии висят в `app-org.kde.*.daemon@autostart` со старым WAYLAND_DISPLAY.
//! Здесь только чистая логика (выбор юнитов, разбор вывода busctl, план передачи) — ввод-вывод в main.rs.

/// Пара «автозапуск Plasma» -> «наш юнит на время перехода».
pub const TELEPHONY: &[(&str, &str)] = &[
    ("app-org.kde.modem.daemon@autostart.service", "n9-kde-modem.service"),
    ("app-org.kde.telephony.daemon@autostart.service", "n9-kde-telephony.service"),
    ("app-org.kde.spacebar.daemon@autostart.service", "n9-kde-spacebar.service"),
];

/// Префиксы KDE-сессионных юнитов вне `plasma-*` (их запускает автозапуск/D-Bus-активация Plasma).
const KDE_PREFIXES: &[&str] = &[
    "app-org.kde.kclockd",
    "app-org.kde.kactivitymanagerd",
    "app-org.kde.polkit-kde-authentication-agent-1",
    "app-org.kde.powerdevil",
    "app-org.kde.kscreenlocker_greet",
    "app-org_kde_powerdevil",
    "app-polkit-kde-authentication-agent-1",
    "app-org.kde.kded6",
    "app-org.kde.plasma-keyboard",
    "app-org.kde.xdg-desktop-portal-kde",
    "xdg-desktop-portal-kde",
];

/// Что нельзя останавливать никогда: свои службы, телефония, звук, ModemManager.
fn protected(name: &str) -> bool {
    name.starts_with("n9-")
        || ["modem", "telephony", "spacebar", "callaudio", "pipewire", "wireplumber", "dbus-broker"]
            .iter()
            .any(|p| name.contains(p))
}

fn is_kde_session_unit(name: &str) -> bool {
    let kind_ok = [".service", ".target", ".scope"].iter().any(|s| name.ends_with(s));
    if !kind_ok {
        return false;
    }
    if name.starts_with("plasma-") {
        return true;
    }
    if KDE_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return true;
    }
    // D-Bus-активированные части Plasma: dbus-:1.N-org.freedesktop.impl.portal.desktop.kde@M.service
    name.starts_with("dbus-") && name.contains("impl.portal.desktop.kde")
}

/// Из вывода `systemctl --user list-units --all --plain --no-legend` выбирает юниты Plasma,
/// которые надо погасить (активные и в переходе). Цели идут первыми: их остановка тянет за собой
/// зависимые. Порядок остальных сохраняется, дубли убираются.
pub fn select_plasma_units(list_units: &str) -> Vec<String> {
    let mut targets = vec![];
    let mut rest = vec![];
    for l in list_units.lines() {
        let l = l.trim_start_matches(|c: char| c == '●' || c == '*' || c.is_whitespace());
        let mut it = l.split_whitespace();
        let (Some(name), Some(_load), Some(active)) = (it.next(), it.next(), it.next()) else { continue };
        if !matches!(active, "active" | "activating" | "reloading" | "deactivating") {
            continue;
        }
        if protected(name) || !is_kde_session_unit(name) {
            continue;
        }
        let v = if name.ends_with(".target") { &mut targets } else { &mut rest };
        if !v.iter().any(|x: &String| x == name) {
            v.push(name.to_string());
        }
    }
    targets.extend(rest);
    targets
}

/// Идёт ли звонок.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum CallStatus {
    /// Звонков нет (или ModemManager/голоса нет вообще).
    Idle,
    /// Есть звонок в активном состоянии (набор, вызов, разговор, удержание, ожидание).
    Busy,
    /// Не удалось выяснить: считаем, что звонок может идти.
    Unknown,
}

/// `busctl --list tree org.freedesktop.ModemManager1` -> пути модемов `/…/Modem/N`.
pub fn parse_modem_paths(tree: &str) -> Vec<String> {
    tree.lines()
        .map(|l| l.trim().trim_start_matches(|c: char| !c.is_ascii_alphanumeric() && c != '/'))
        .filter(|l| {
            l.strip_prefix("/org/freedesktop/ModemManager1/Modem/")
                .map(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false)
        })
        .map(str::to_string)
        .collect()
}

/// `busctl get-property ... Calls` (`ao 2 "/…/Call/0" "/…/Call/1"`) -> пути звонков.
pub fn parse_object_paths(out: &str) -> Vec<String> {
    out.split('"').skip(1).step_by(2).filter(|s| s.starts_with('/')).map(str::to_string).collect()
}

/// `busctl get-property ... Call State` (`i 4`) -> число.
pub fn parse_call_state(out: &str) -> Option<i32> {
    out.split_whitespace().last()?.parse().ok()
}

/// MMCallState: 0 unknown, 1 dialing, 2 ringing-out, 3 ringing-in, 4 active, 5 held, 6 waiting,
/// 7 terminated. Звонок «идёт» для 1..=6; terminated/unknown не держат телефонию.
pub fn call_state_busy(state: i32) -> bool {
    (1..=6).contains(&state)
}

/// Что делать с телефонией.
#[derive(Debug, PartialEq, Eq)]
pub enum Handover {
    /// Ни один автозапуск Plasma не активен — переводить нечего.
    Nothing,
    /// Звонок идёт (или неизвестно): ничего не трогаем, повторить позже.
    Defer,
    /// Остановить `stop` (юниты Plasma-автозапуска), затем сразу запустить `start`.
    Switch { stop: Vec<String>, start: Vec<String> },
}

/// `wanted` — какие n9-kde-* нужны по session.conf, `app_active` — активные автозапуски Plasma.
pub fn plan_handover(wanted: &[&str], app_active: &[&str], call: CallStatus) -> Handover {
    let pairs: Vec<(&str, &str)> = TELEPHONY
        .iter()
        .copied()
        .filter(|(app, n9)| wanted.contains(n9) && app_active.contains(app))
        .collect();
    if pairs.is_empty() {
        return Handover::Nothing;
    }
    if call != CallStatus::Idle {
        return Handover::Defer;
    }
    Handover::Switch {
        stop: pairs.iter().map(|(a, _)| a.to_string()).collect(),
        // Порядок как в TELEPHONY: modem-daemon первым — остальные демоны ходят к нему.
        start: pairs.iter().map(|(_, n)| n.to_string()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "\
plasma-workspace-wayland.target loaded active active Plasma workspace
plasma-kwin_wayland.service loaded active running KDE Window Manager
plasma-plasmashell.service loaded active running KDE Plasma Workspace
plasma-kded6.service loaded active running KDE Daemon 6
plasma-ksmserver.service loaded active running KDE Session Management Server
plasma-old.service loaded failed failed dead one
plasma-gone.service loaded inactive dead gone
app-org.kde.kclockd@autostart.service loaded active running Clock
app-org.kde.kactivitymanagerd@autostart.service loaded active running Act
app-org.kde.polkit-kde-authentication-agent-1@autostart.service loaded active running Pk
app-org.kde.modem.daemon@autostart.service loaded active running Modem
app-org.kde.telephony.daemon@autostart.service loaded active running Tel
app-org.kde.spacebar.daemon@autostart.service loaded active running SMS
app-org.kde.mobile.plasmasettings-18e1.scope loaded active running settings
dbus-:1.2-org.freedesktop.impl.portal.desktop.kde@3.service loaded active running portal
dbus-broker.service loaded active running bus
n9-notifyd.service loaded active running notifyd
n9-kde-modem.service loaded active running kde modem
pipewire.service loaded active running pw
plasma-n9-modem-helper.service loaded active running guarded
";

    #[test]
    fn selects_only_kde_session_units_targets_first() {
        let v = select_plasma_units(LIST);
        assert_eq!(v[0], "plasma-workspace-wayland.target");
        for u in [
            "plasma-kwin_wayland.service",
            "plasma-plasmashell.service",
            "plasma-kded6.service",
            "plasma-ksmserver.service",
            "app-org.kde.kclockd@autostart.service",
            "app-org.kde.kactivitymanagerd@autostart.service",
            "app-org.kde.polkit-kde-authentication-agent-1@autostart.service",
            "dbus-:1.2-org.freedesktop.impl.portal.desktop.kde@3.service",
        ] {
            assert!(v.iter().any(|x| x == u), "нет {u}: {v:?}");
        }
        assert_eq!(v.len(), 9, "{v:?}");
    }

    #[test]
    fn never_selects_telephony_n9_audio_or_inactive() {
        let v = select_plasma_units(LIST);
        for bad in [
            "app-org.kde.modem.daemon@autostart.service",
            "app-org.kde.telephony.daemon@autostart.service",
            "app-org.kde.spacebar.daemon@autostart.service",
            "n9-notifyd.service",
            "n9-kde-modem.service",
            "pipewire.service",
            "dbus-broker.service",
            "plasma-gone.service",
            "plasma-old.service",
            "plasma-n9-modem-helper.service",
            "app-org.kde.mobile.plasmasettings-18e1.scope",
        ] {
            assert!(!v.iter().any(|x| x == bad), "лишний {bad}: {v:?}");
        }
    }

    #[test]
    fn empty_and_garbage_list_is_empty() {
        assert!(select_plasma_units("").is_empty());
        assert!(select_plasma_units("мусор\n\n  \n").is_empty());
    }

    #[test]
    fn bullet_prefix_and_duplicates() {
        let v = select_plasma_units("● plasma-a.service loaded activating start x\nplasma-a.service loaded active running x\n");
        assert_eq!(v, vec!["plasma-a.service"]);
    }

    #[test]
    fn parses_busctl() {
        let tree = "/org/freedesktop/ModemManager1\n/org/freedesktop/ModemManager1/Bearer/0\n\
                    /org/freedesktop/ModemManager1/Modem\n/org/freedesktop/ModemManager1/Modem/0\n\
                    /org/freedesktop/ModemManager1/Modem/1\n/org/freedesktop/ModemManager1/Modem/0/x\n";
        assert_eq!(
            parse_modem_paths(tree),
            vec!["/org/freedesktop/ModemManager1/Modem/0", "/org/freedesktop/ModemManager1/Modem/1"]
        );
        assert_eq!(
            parse_object_paths("ao 2 \"/org/freedesktop/ModemManager1/Call/0\" \"/org/freedesktop/ModemManager1/Call/1\"\n"),
            vec!["/org/freedesktop/ModemManager1/Call/0", "/org/freedesktop/ModemManager1/Call/1"]
        );
        assert!(parse_object_paths("ao 0\n").is_empty());
        assert_eq!(parse_call_state("i 4\n"), Some(4));
        assert_eq!(parse_call_state("мусор"), None);
        assert!(call_state_busy(1) && call_state_busy(4) && call_state_busy(6));
        assert!(!call_state_busy(0) && !call_state_busy(7));
    }

    const ALL: &[&str] = &["n9-kde-modem.service", "n9-kde-telephony.service", "n9-kde-spacebar.service"];
    const APPS: &[&str] = &[
        "app-org.kde.modem.daemon@autostart.service",
        "app-org.kde.telephony.daemon@autostart.service",
        "app-org.kde.spacebar.daemon@autostart.service",
    ];

    #[test]
    fn handover_nothing_on_normal_boot() {
        assert_eq!(plan_handover(ALL, &[], CallStatus::Idle), Handover::Nothing);
        // даже при звонке: нечего переводить, значит и откладывать нечего
        assert_eq!(plan_handover(ALL, &[], CallStatus::Busy), Handover::Nothing);
    }

    #[test]
    fn handover_defers_during_call_or_unknown() {
        assert_eq!(plan_handover(ALL, APPS, CallStatus::Busy), Handover::Defer);
        assert_eq!(plan_handover(ALL, APPS, CallStatus::Unknown), Handover::Defer);
    }

    #[test]
    fn handover_switches_when_idle_modem_first() {
        match plan_handover(ALL, APPS, CallStatus::Idle) {
            Handover::Switch { stop, start } => {
                assert_eq!(stop, APPS);
                assert_eq!(start, ALL);
            }
            h => panic!("{h:?}"),
        }
    }

    #[test]
    fn handover_only_wanted_and_active() {
        // sms не через KDE (wanted без spacebar), активны только modem и spacebar
        let wanted = &ALL[..2];
        match plan_handover(wanted, &[APPS[0], APPS[2]], CallStatus::Idle) {
            Handover::Switch { stop, start } => {
                assert_eq!(stop, vec![APPS[0]]);
                assert_eq!(start, vec![ALL[0]]);
            }
            h => panic!("{h:?}"),
        }
        assert_eq!(plan_handover(&[], APPS, CallStatus::Idle), Handover::Nothing);
    }
}
