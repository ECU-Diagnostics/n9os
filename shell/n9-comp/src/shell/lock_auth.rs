//! Подлинность окон поверх замка.
//!
//! app_id задаёт сам клиент, поэтому одного имени мало: любой клиент мог назваться
//! `n9-callui` и оказаться над замком. Композитор берёт PID из `SO_PEERCRED`
//! (подделать нельзя), читает `readlink /proc/<pid>/exe` один раз при показе окна и
//! кэширует результат в data_map поверхности. В горячем пути (фокус, отрисовка,
//! foreign-toplevel) читается только кэш; нет записи — запрещено.

use smithay::{
    reexports::wayland_server::{protocol::wl_surface::WlSurface, DisplayHandle, Resource},
    wayland::compositor::with_states,
};

/// Какой исполняемый файл вправе владеть окном с этим app_id над замком.
/// `n9-callui` — окно вызова n9-dialer, `n9-alarm` — звонок будильника n9-clock.
const TRUSTED: [(&str, &str); 2] =
    [("n9-callui", "/usr/bin/n9-dialer"), ("n9-alarm", "/usr/bin/n9-clock")];

/// Единственный бинарь, которому позволено перехватить уже взведённую блокировку.
const LOCKER_EXE: &str = "/usr/bin/n9-lock";

/// Чистое решение: клиент с таким `exe` вправе занять замок, когда экран уже заперт.
pub(crate) fn locker_decide(exe: Option<&str>) -> bool {
    exe == Some(LOCKER_EXE)
}

/// `/proc/<pid>/exe` клиента по SO_PEERCRED.
pub(crate) fn client_exe(
    client: &smithay::reexports::wayland_server::Client,
    dh: &DisplayHandle,
) -> Option<String> {
    let cr = client.get_credentials(dh).ok().filter(|cr| cr.pid > 0)?;
    std::fs::read_link(format!("/proc/{}/exe", cr.pid)).ok()?.to_str().map(str::to_owned)
}

/// Кэш `/proc/<pid>/exe` клиента: `None` — прочесть не удалось.
struct ExeMark(Option<String>);

/// Чистое решение: можно ли окну с `app_id`, клиент которого запущен из `exe`, быть над замком.
/// `exe` — результат readlink как есть; суффикс " (deleted)" (бинарь удалён или заменён
/// обновлением) запрещает.
pub(crate) fn decide(app_id: &str, exe: Option<&str>) -> bool {
    let Some(exe) = exe else { return false };
    TRUSTED.iter().any(|(id, path)| *id == app_id && *path == exe)
}

/// Запомнить исполняемый файл клиента поверхности. Вызывать при map, один раз.
pub(crate) fn record_exe(surface: &WlSurface, dh: &DisplayHandle) {
    let known = with_states(surface, |s| s.data_map.get::<ExeMark>().is_some());
    if known {
        return;
    }
    let exe = surface
        .client()
        .and_then(|c| c.get_credentials(dh).ok())
        .filter(|cr| cr.pid > 0)
        .and_then(|cr| std::fs::read_link(format!("/proc/{}/exe", cr.pid)).ok())
        .and_then(|p| p.to_str().map(str::to_owned));
    with_states(surface, |s| {
        s.data_map.insert_if_missing(|| ExeMark(exe));
    });
}

/// Окно (корень `surface`) с этим app_id разрешено над замком. Только кэш, без ввода-вывода.
pub(crate) fn surface_allowed(surface: &WlSurface, app_id: &str) -> bool {
    if !super::focus::lock_allowed_app_id(app_id) {
        return false;
    }
    with_states(surface, |s| s.data_map.get::<ExeMark>().is_some_and(|m| decide(app_id, m.0.as_deref())))
}

#[cfg(test)]
mod tests {
    use super::decide;

    #[test]
    fn only_n9_lock_takes_a_held_lock() {
        use super::locker_decide;
        assert!(locker_decide(Some("/usr/bin/n9-lock")));
        assert!(!locker_decide(Some("/usr/bin/n9-lock (deleted)")));
        assert!(!locker_decide(Some("/usr/bin/foot")));
        assert!(!locker_decide(Some("/tmp/n9-lock")));
        assert!(!locker_decide(None));
    }

    #[test]
    fn genuine_binaries_pass() {
        assert!(decide("n9-callui", Some("/usr/bin/n9-dialer")));
        assert!(decide("n9-alarm", Some("/usr/bin/n9-clock")));
    }

    #[test]
    fn spoofed_app_id_is_denied() {
        assert!(!decide("n9-callui", Some("/usr/bin/foot")));
        assert!(!decide("n9-callui", Some("/home/user/evil")));
        assert!(!decide("n9-alarm", Some("/tmp/n9-clock")));
    }

    #[test]
    fn binaries_do_not_swap_ids() {
        assert!(!decide("n9-alarm", Some("/usr/bin/n9-dialer")));
        assert!(!decide("n9-callui", Some("/usr/bin/n9-clock")));
    }

    #[test]
    fn deleted_or_replaced_binary_is_denied() {
        assert!(!decide("n9-callui", Some("/usr/bin/n9-dialer (deleted)")));
        assert!(!decide("n9-alarm", Some("/usr/bin/n9-clock (deleted)")));
    }

    #[test]
    fn unknown_exe_or_id_is_denied() {
        assert!(!decide("n9-callui", None));
        assert!(!decide("firefox", Some("/usr/bin/n9-dialer")));
        assert!(!decide("", Some("/usr/bin/n9-dialer")));
        assert!(!decide("n9-callui", Some("")));
    }
}
