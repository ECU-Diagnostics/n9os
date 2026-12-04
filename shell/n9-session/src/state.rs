//! Учёт падений сессии и решение «n9 или Plasma». Чистая логика — без ввода-вывода,
//! чтобы тестировать юнит-тестами.

/// Окно, в котором считаются падения, и порог.
pub const WINDOW_SECS: u64 = 120;
pub const MAX_CRASHES: usize = 3;
/// Композитор, проживший меньше этого, считается упавшим, даже если вышел с кодом 0.
pub const MIN_ALIVE_SECS: u64 = 10;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Mode {
    N9,
    Plasma,
}

/// Режим из файла /etc/n9/session-mode. Всё, кроме явного «n9», — Plasma (безопасный дефолт).
pub fn parse_mode(s: &str) -> Mode {
    match s.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')) {
        Some("n9") => Mode::N9,
        _ => Mode::Plasma,
    }
}

/// Метки времени (секунды unix), по одной в строке; мусор пропускается.
pub fn parse_times(s: &str) -> Vec<u64> {
    s.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

pub fn format_times(t: &[u64]) -> String {
    let mut s = String::new();
    for x in t {
        s.push_str(&x.to_string());
        s.push('\n');
    }
    s
}

/// Оставляет только падения внутри окна (и не из будущего дальше, чем на окно — часы могли уйти назад).
pub fn prune(times: &[u64], now: u64) -> Vec<u64> {
    times
        .iter()
        .copied()
        .filter(|&t| t <= now.saturating_add(WINDOW_SECS) && now.saturating_sub(t) <= WINDOW_SECS)
        .collect()
}

pub fn should_fallback(times: &[u64], now: u64) -> bool {
    prune(times, now).len() >= MAX_CRASHES
}

/// Считать ли завершение композитора падением.
pub fn is_crash(exit_ok: bool, alive_secs: u64) -> bool {
    !exit_ok || alive_secs < MIN_ALIVE_SECS
}

/// Обязательные юниты `n9-session.target`. Только их проверяем и рестартуем.
/// Телефония, звук и необязательные (dialer/sms/KDE) сюда не входят — их цикл рестарта не трогает.
pub const REQUIRED_UNITS: &[&str] = &[
    "n9-notifyd.service",
    "n9-powerd.service",
    "n9-lock.service",
    "n9-shell.service",
    "n9-keyboard.service",
    "n9-polkit.service",
    "n9-clock.service",
];

/// Сколько раз одну обязательную службу можно рестартануть, если она не active.
pub const MAX_UNIT_RESTARTS: u32 = 2;

/// Пауза между попытками рестарта, миллисекунды (`signalfd`/poll, не sleep).
pub const RESTART_WAIT_MS: i32 = 400;

/// Кому из переданного списка нужен `systemctl restart`.
/// Правило: не active и `attempts < 2` → рестарт; иначе оставить.
/// Имена не фильтруются: вызывающий передаёт только `REQUIRED_UNITS`.
pub fn needs_restart<'a>(units: &[(&'a str, bool, u32)]) -> Vec<&'a str> {
    units
        .iter()
        .filter(|(_, active, attempts)| !*active && *attempts < MAX_UNIT_RESTARTS)
        .map(|(name, _, _)| *name)
        .collect()
}

/// Строка в `session.log`, когда служба не active и попыток уже `MAX_UNIT_RESTARTS`.
/// `None` — жива или бюджет ещё не кончился.
pub fn give_up_line(unit: &str, active: bool, attempts: u32) -> Option<String> {
    if !active && attempts >= MAX_UNIT_RESTARTS {
        Some(format!(
            "служба {unit}: не поднялась после {attempts} попыток, бюджет рестартов исчерпан"
        ))
    } else {
        None
    }
}

/// Разбор `systemctl show -p ActiveState -p Job`: юнит в переходе (activating/reloading/
/// deactivating) или у него есть задание в очереди — рестартовать нельзя, systemd его ещё ведёт.
pub fn show_is_transient(out: &str) -> bool {
    out.lines().any(|l| {
        let l = l.trim();
        match l.split_once('=') {
            Some(("ActiveState", v)) => matches!(v, "activating" | "reloading" | "deactivating"),
            Some(("Job", v)) => !v.is_empty() && v != "0",
            _ => false,
        }
    })
}

/// Нужен ли `daemon-reload` при входе, по выводу `systemctl --user show -p LoadState -p NeedDaemonReload U1 U2 ...`.
/// Перечитывать юниты нужно, только если user-менеджер (Linger=yes) пережил обновление юнитов; свежий менеджер
/// только что прочёл всё сам, а лишний reload блокирует его D-Bus на секунды (на телефоне 6,6 с при загрузке).
/// Любая неясность (пустой вывод, не все юниты, не `loaded`, `yes`) -> true: ошибиться безопаснее в сторону reload.
pub fn reload_needed(out: &str, expected_units: usize) -> bool {
    let mut blocks = 0usize;
    let mut loaded = 0usize;
    let mut fresh = 0usize;
    for l in out.lines().map(str::trim) {
        match l.split_once('=') {
            Some(("LoadState", v)) => {
                blocks += 1;
                if v == "loaded" {
                    loaded += 1;
                }
            }
            Some(("NeedDaemonReload", "no")) => fresh += 1,
            _ => {}
        }
    }
    !(expected_units > 0 && blocks == expected_units && loaded == expected_units && fresh == expected_units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_skipped_only_when_everything_fresh() {
        let ok = "LoadState=loaded\nNeedDaemonReload=no\n\nLoadState=loaded\nNeedDaemonReload=no\n";
        assert!(!reload_needed(ok, 2));
        assert!(reload_needed(ok, 3), "не все юниты в выводе");
        assert!(reload_needed("", 2));
        assert!(reload_needed(ok, 0));
        let stale = "LoadState=loaded\nNeedDaemonReload=yes\n\nLoadState=loaded\nNeedDaemonReload=no\n";
        assert!(reload_needed(stale, 2));
        let missing = "LoadState=loaded\nNeedDaemonReload=no\n\nLoadState=not-found\nNeedDaemonReload=no\n";
        assert!(reload_needed(missing, 2));
    }

    #[test]
    fn mode_default_is_plasma() {
        assert_eq!(parse_mode(""), Mode::Plasma);
        assert_eq!(parse_mode("garbage"), Mode::Plasma);
        assert_eq!(parse_mode("# c\n\nn9\n"), Mode::N9);
        assert_eq!(parse_mode("  n9  \n"), Mode::N9);
        assert_eq!(parse_mode("N9"), Mode::Plasma);
        assert_eq!(parse_mode("plasma"), Mode::Plasma);
    }

    #[test]
    fn three_in_two_minutes() {
        let now = 1000;
        assert!(!should_fallback(&[900, 950], now));
        assert!(should_fallback(&[900, 950, 990], now));
        // одно старое — не считается
        assert!(!should_fallback(&[800, 950, 990], now));
        // граница окна включительно
        assert!(should_fallback(&[880, 950, 990], now));
        assert!(!should_fallback(&[879, 950, 990], now));
    }

    #[test]
    fn clock_going_back_does_not_poison() {
        // метки далеко «из будущего» (часы откатили) игнорируются
        assert!(!should_fallback(&[5000, 5001, 5002], 1000));
    }

    #[test]
    fn times_roundtrip() {
        let v = vec![1, 2, 3];
        assert_eq!(parse_times(&format_times(&v)), v);
        assert_eq!(parse_times("x\n5\n\n 7 \n"), vec![5, 7]);
    }

    #[test]
    fn crash_rule() {
        assert!(is_crash(false, 1000));
        assert!(is_crash(true, 3));
        assert!(!is_crash(true, 3600));
    }

    #[test]
    fn required_units_are_exactly_the_session_core() {
        assert_eq!(
            REQUIRED_UNITS,
            &[
                "n9-notifyd.service",
                "n9-powerd.service",
                "n9-lock.service",
                "n9-shell.service",
                "n9-keyboard.service",
                "n9-polkit.service",
                "n9-clock.service",
            ][..]
        );
        // Сознательно не рестартуем и не опрашиваем в цикле проверки.
        let banned = [
            "ModemManager",
            "n9-callaudiod",
            "pipewire",
            "wireplumber",
            "telephony",
            "spacebar",
            "n9-dialer",
            "n9-sms",
            "n9-kde",
        ];
        for u in REQUIRED_UNITS {
            for b in banned {
                assert!(!u.contains(b), "{u} содержит {b}");
            }
        }
        assert_eq!(MAX_UNIT_RESTARTS, 2);
        assert_eq!(RESTART_WAIT_MS, 400);
    }

    #[test]
    fn required_units_have_polkit_and_powerd_not_phone() {
        assert!(REQUIRED_UNITS.contains(&"n9-polkit.service"));
        assert!(REQUIRED_UNITS.contains(&"n9-powerd.service"));
        for u in REQUIRED_UNITS {
            for b in ["modem", "spacebar", "telephony", "callaudiod"] {
                assert!(!u.contains(b), "{u} содержит {b}");
            }
        }
    }

    #[test]
    fn give_up_only_when_inactive_and_budget_spent() {
        assert_eq!(give_up_line("n9-lock.service", true, 0), None);
        assert_eq!(give_up_line("n9-lock.service", true, MAX_UNIT_RESTARTS), None);
        assert_eq!(give_up_line("n9-lock.service", true, MAX_UNIT_RESTARTS + 5), None);
        assert_eq!(give_up_line("n9-lock.service", false, 0), None);
        assert_eq!(give_up_line("n9-lock.service", false, MAX_UNIT_RESTARTS - 1), None);
        let line = give_up_line("n9-lock.service", false, MAX_UNIT_RESTARTS).unwrap();
        assert!(line.contains("n9-lock.service"), "{line}");
        assert!(line.contains(&MAX_UNIT_RESTARTS.to_string()), "{line}");
        assert!(line.contains("попыт"), "{line}");
        let more = give_up_line("n9-polkit.service", false, 3).unwrap();
        assert!(more.contains("n9-polkit.service"), "{more}");
        assert!(more.contains('3'), "{more}");
    }

    #[test]
    fn transient_units_are_not_restarted() {
        assert!(show_is_transient("ActiveState=activating\n"));
        assert!(show_is_transient("Job=17\nActiveState=inactive\n"));
        assert!(show_is_transient("ActiveState=reloading"));
        assert!(!show_is_transient("ActiveState=inactive\n"));
        assert!(!show_is_transient("ActiveState=failed\nJob=\n"));
        assert!(!show_is_transient(""));
    }

    #[test]
    fn restart_only_when_inactive_and_attempts_below_two() {
        assert!(needs_restart(&[]).is_empty());
        assert!(needs_restart(&[("n9-shell.service", true, 0)]).is_empty());
        assert!(needs_restart(&[("n9-shell.service", true, 1)]).is_empty());
        assert!(needs_restart(&[("n9-shell.service", true, 99)]).is_empty());
        assert_eq!(needs_restart(&[("n9-shell.service", false, 0)]), vec!["n9-shell.service"]);
        assert_eq!(needs_restart(&[("n9-shell.service", false, 1)]), vec!["n9-shell.service"]);
        assert!(needs_restart(&[("n9-shell.service", false, 2)]).is_empty());
        assert!(needs_restart(&[("n9-shell.service", false, 3)]).is_empty());

        let mixed = [
            ("n9-notifyd.service", true, 0),
            ("n9-powerd.service", false, 0),
            ("n9-lock.service", false, 1),
            ("n9-shell.service", false, 2),
            ("n9-keyboard.service", false, 3),
            ("n9-polkit.service", true, 5),
            ("n9-clock.service", false, 0),
        ];
        assert_eq!(
            needs_restart(&mixed),
            vec!["n9-powerd.service", "n9-lock.service", "n9-clock.service"]
        );
    }
}
