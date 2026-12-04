// Текст для интегратора: как будить телефон из suspend.
// Ни systemctl, ни setcap, ни rtcwake отсюда не запускаются.
// Файл юнита из кода демона не пишется: тот же текст лежит в packaging/n9-clock-wake.service.

/// Полный текст системного юнита. Копия — n9-clock/packaging/n9-clock-wake.service.
/// Демон этот текст только печатает в integrator_note, на диск не кладёт.
pub fn system_unit() -> String {
    SYSTEM_UNIT.to_string()
}

const SYSTEM_UNIT: &str = r#"# Системный юнит (не user). Программа этот файл не пишет и не вызывает systemctl, setcap, rtcwake.
# user-юнит n9-session/packaging/systemd-user/n9-clock.service capability не получит,
# systemd --user AmbientCapabilities не выдаёт, и он НЕ будит из suspend.
# Этот системный юнит — механизм, который будит, потому что timerfd CLOCK_REALTIME_ALARM
# создаётся уже с capability в permitted.
#
# Запасной механизм на уже существующий user-юнит (программа setcap не вызывает):
#   setcap cap_wake_alarm+ep /usr/bin/n9-clock
# Обновление пакета снимает setcap, если в PKGBUILD нет install-хука.
# Хук в PKGBUILD отсюда не пишется. Строка хука для интегратора:
#   setcap cap_wake_alarm+ep "$pkgdir/usr/bin/n9-clock"
#
# user timer НЕ будит из suspend (недостаточен). rtcwake -m no -t <unix> — только root.
# Программа их не вызывает.

[Unit]
Description=n9-clock демон с CAP_WAKE_ALARM (будит из suspend)

[Service]
Type=simple
User=user
ExecStart=/usr/bin/n9-clock --daemon
Restart=on-failure
AmbientCapabilities=CAP_WAKE_ALARM
CapabilityBoundingSet=CAP_WAKE_ALARM
NoNewPrivileges=no

[Install]
WantedBy=multi-user.target
"#;

/// Текст для интегратора. has_cap=true -> у демона есть CAP_WAKE_ALARM и свой таймер
/// CLOCK_REALTIME_ALARM будит сам. has_cap=false -> будит системный помощник n9-wakerd
/// (org.n9.WakeAlarm1, unit n9-wakerd.service из packaging/wakerd/); демон шлёт ему время.
/// Программа systemctl, setcap и rtcwake не вызывает.
pub fn integrator_note(has_cap: bool) -> String {
    if has_cap {
        "У демона есть CAP_WAKE_ALARM: timerfd на CLOCK_REALTIME_ALARM будит из suspend. Время также шлётся n9-wakerd.".into()
    } else {
        "Без CAP_WAKE_ALARM у демона из suspend будит системный помощник n9-wakerd (org.n9.WakeAlarm1): \
демон шлёт ему время ближайшего события. Установка: packaging/wakerd/INSTALL (в REPORT-C3.md). \
Запасной вариант без помощника — systemd --user timer (user_timer_unit), он НЕ будит из suspend; \
setcap и rtcwake программа не вызывает.\n"
            .into()
    }
}

/// Юнит systemd --user. OnCalendar из unix UTC в форме YYYY-MM-DD HH:MM:SS, таймер oneshot,
/// ExecStart указывает бинарь с аргументом `--ring alarm:ID`. Persistent=true.
/// Не писать файл. Чистая строка.
pub fn user_timer_unit(alarm_id: u32, unix_utc: i64) -> String {
    let when = format!("{} UTC", fmt_unix_utc(unix_utc));
    format!(
        "\
# systemd --user. Программа файл не пишет и systemctl не вызывает.
# Этот таймер НЕ будит из suspend.
# ~/.config/systemd/user/n9-clock-alarm-{alarm_id}.timer
[Unit]
Description=n9-clock запасной будильник {alarm_id}

[Timer]
OnCalendar={when}
AccuracySec=1s
Persistent=true
Unit=n9-clock-alarm-{alarm_id}.service

[Install]
WantedBy=timers.target

# ~/.config/systemd/user/n9-clock-alarm-{alarm_id}.service
[Unit]
Description=n9-clock звонок будильника {alarm_id}

[Service]
Type=oneshot
ExecStart=/usr/bin/n9-clock --ring alarm:{alarm_id}
"
    )
}

/// UTC без локали: libc gmtime_r, не местный пояс.
fn fmt_unix_utc(unix: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt = unix as libc::time_t;
    if unsafe { libc::gmtime_r(&tt, &mut tm) }.is_null() {
        return "1970-01-01 00:00:00".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_with_cap_uses_alarm_clock() {
        let s = integrator_note(true);
        assert!(s.contains("CLOCK_REALTIME_ALARM"), "{s}");
        assert!(!s.contains("rtcwake"), "{s}");
    }

    #[test]
    fn note_without_cap_points_to_helper() {
        let s = integrator_note(false);
        assert!(s.contains("n9-wakerd"), "{s}");
        assert!(s.contains("org.n9.WakeAlarm1"), "{s}");
        assert!(s.contains("НЕ будит"), "{s}");
    }

    #[test]
    fn user_timer_epoch_persistent_and_id() {
        let u = user_timer_unit(42, 0);
        assert!(u.contains("alarm:42"), "{u}");
        assert!(u.contains("--ring alarm:42"), "{u}");
        assert!(u.contains("Persistent=true"), "{u}");
        assert!(u.contains("1970-01-01 00:00:00 UTC"), "{u}");
        assert!(u.contains("oneshot"), "{u}");
        assert!(u.contains("OnCalendar=1970-01-01 00:00:00 UTC"), "{u}");
    }

    #[test]
    fn system_unit_is_the_wake_mechanism() {
        let u = system_unit();
        assert!(u.contains("User=user"), "{u}");
        assert!(u.contains("AmbientCapabilities=CAP_WAKE_ALARM"), "{u}");
        assert!(u.contains("CapabilityBoundingSet=CAP_WAKE_ALARM"), "{u}");
        assert!(u.contains("NoNewPrivileges=no"), "{u}");
        assert!(u.contains("ExecStart=/usr/bin/n9-clock --daemon"), "{u}");
        assert!(u.contains("Restart=on-failure"), "{u}");
        assert!(u.contains("n9-session/packaging/systemd-user/n9-clock.service"), "{u}");
        assert!(u.contains("systemd --user AmbientCapabilities не выдаёт"), "{u}");
        assert!(u.contains("НЕ будит из suspend"), "{u}");
        assert!(u.contains("capability в permitted"), "{u}");
        assert!(u.contains("setcap cap_wake_alarm+ep /usr/bin/n9-clock"), "{u}");
        assert!(u.contains("PKGBUILD"), "{u}");
        assert!(u.contains("setcap cap_wake_alarm+ep \"$pkgdir/usr/bin/n9-clock\""), "{u}");
        // Основной путь без capability — n9-wakerd (C3); системный юнит — запасной.
        assert!(integrator_note(false).contains("n9-wakerd"));
    }

    #[test]
    fn user_timer_known_utc_instant() {
        // 1_700_000_000 = 2023-11-14 22:13:20 UTC
        let u = user_timer_unit(7, 1_700_000_000);
        assert!(u.contains("alarm:7"), "{u}");
        assert!(u.contains("2023-11-14 22:13:20 UTC"), "{u}");
    }
}
