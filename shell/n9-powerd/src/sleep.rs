//! Inhibitors logind и PrepareForSleep. Поток `sleep` блокируется на шине.
//! Сначала две подписки, потом Inhibit. Suspend, Reboot и PowerOff отсюда не вызываются.
//! `handle-power-key`/`block` держится до конца потока.
//! `sleep`/`delay` — только при `lock_before_sleep`: на PrepareForSleep(true) синхронный
//! Session.Lock, затем delay-fd отпускается всегда (иначе чужой сон зависнет).

use std::sync::mpsc::{self, Sender};

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type;
use zbus::zvariant::{OwnedFd, OwnedObjectPath};
use zbus::{MatchRule, Message};

const LOGIN: &str = "org.freedesktop.login1";
const LOGIN_PATH: &str = "/org/freedesktop/login1";
const LOGIN_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIN_SESSION: &str = "org.freedesktop.login1.Session";
const SESSION_AUTO: &str = "/org/freedesktop/login1/session/auto";
const POLKIT: &str = "org.freedesktop.PolicyKit1";
const DBUS_IFACE: &str = "org.freedesktop.DBus";
const WHO: &str = "n9-powerd";
const RULES: &str = "/usr/share/polkit-1/rules.d/50-n9-power.rules";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Сон: синхронный Session.Lock, затем отпустить delay-fd.
    LockThenRelease,
    /// Пробуждение: снова взять delay-inhibitor.
    Reacquire,
}

pub fn on_prepare(going_to_sleep: bool) -> Step {
    if going_to_sleep { Step::LockThenRelease } else { Step::Reacquire }
}

/// Повторять Inhibit: AccessDenied, ServiceUnknown и NoReply — да; InvalidArgs — нет.
pub fn retry_inhibit(error_name: &str) -> bool {
    matches!(error_name.rsplit('.').next().unwrap_or(""), "AccessDenied" | "ServiceUnknown" | "NoReply")
}

/// auto удался → этот путь; иначе путь GetSessionByPID, если не пустой; иначе Lock не делать.
pub fn session_lock_path<'a>(auto_ok: bool, by_pid: Option<&'a str>) -> Option<&'a str> {
    if auto_ok {
        Some(SESSION_AUTO)
    } else {
        by_pid.filter(|p| !p.is_empty())
    }
}

fn inhibit_fail_line(what: &str, mode: &str, err: &str) -> String {
    format!("n9-powerd: inhibitor {what}/{mode} не взят: {err}; нужно {RULES} из пакета n9-powerd")
}

/// Поток `sleep` всегда: кнопка питания и, если `lock_before_sleep`, delay перед сном.
/// Блокируется на сигналах шины. Таймера нет. Второй executor не поднимает:
/// ответы методов возит уже поток blocking-соединения.
pub fn spawn(system: Connection, lock_before_sleep: bool) {
    if let Err(e) = std::thread::Builder::new().name("sleep".into()).spawn(move || {
        if let Err(e) = run(system, lock_before_sleep) {
            eprintln!("n9-powerd: системная шина: {e}");
        }
    }) {
        eprintln!("n9-powerd: поток сна: {e}");
    }
}

struct Inhibitor {
    what: &'static str,
    mode: &'static str,
    why: &'static str,
    /// `handle-power-key` не отпускается до выхода из `run`.
    fd: Option<OwnedFd>,
    logged: bool,
    /// InvalidArgs и прочие неповторяемые ошибки — больше не звать Inhibit.
    give_up: bool,
}

impl Inhibitor {
    fn new(what: &'static str, mode: &'static str, why: &'static str) -> Self {
        Self { what, mode, why, fd: None, logged: false, give_up: false }
    }
}

struct State {
    lock_before_sleep: bool,
    power: Inhibitor,
    delay: Inhibitor,
    /// Между PrepareForSleep(true) и (false) delay не брать: иначе чужой сон ждёт нас снова.
    delay_released: bool,
}

fn retry_bus(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(name, _, _) => retry_inhibit(&name.to_string()),
        zbus::Error::FDO(f) => retry_fdo(f),
        _ => false,
    }
}

fn retry_fdo(e: &zbus::fdo::Error) -> bool {
    match e {
        zbus::fdo::Error::AccessDenied(_) | zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NoReply(_) => true,
        zbus::fdo::Error::ZBus(inner) => retry_bus(inner),
        _ => false,
    }
}

fn polkit_rule() -> zbus::Result<MatchRule<'static>> {
    Ok(MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface(DBUS_IFACE)?
        .member("NameOwnerChanged")?
        .add_arg(POLKIT)?
        .build())
}

fn manager<'a>(system: &'a Connection) -> zbus::Result<Proxy<'a>> {
    Proxy::new(system, LOGIN, LOGIN_PATH, LOGIN_MANAGER)
}

fn try_inhibit(system: &Connection, inh: &mut Inhibitor) {
    if inh.fd.is_some() || inh.give_up {
        return;
    }
    let taken = manager(system).and_then(|p| p.call("Inhibit", &(inh.what, WHO, inh.why, inh.mode)));
    match taken {
        Ok(fd) => {
            inh.fd = Some(fd);
            inh.logged = false;
            inh.give_up = false;
        }
        Err(e) => {
            if !inh.logged {
                eprintln!("{}", inhibit_fail_line(inh.what, inh.mode, &e.to_string()));
                inh.logged = true;
            }
            inh.give_up = !retry_bus(&e);
        }
    }
}

fn session_by_pid(system: &Connection) -> Option<String> {
    let msg = manager(system).and_then(|p| p.call_method("GetSessionByPID", &(std::process::id()))).ok()?;
    let path: OwnedObjectPath = msg.body().deserialize().ok()?;
    let s = path.as_str();
    if s.is_empty() { None } else { Some(s.to_owned()) }
}

fn lock_at(system: &Connection, path: &str) -> zbus::Result<()> {
    let session = Proxy::new(system, LOGIN, path, LOGIN_SESSION)?;
    session.call::<_, _, ()>("Lock", &())
}

fn lock_session(system: &Connection) {
    let auto_err = match lock_at(system, SESSION_AUTO) {
        Ok(()) => return,
        Err(e) => e,
    };
    let by_pid = session_by_pid(system);
    match session_lock_path(false, by_pid.as_deref()) {
        Some(path) => {
            if let Err(e) = lock_at(system, path) {
                eprintln!("n9-powerd: Lock перед сном: {e}");
            }
        }
        None => eprintln!("n9-powerd: Lock перед сном: {auto_err}"),
    }
}

fn on_signal(system: &Connection, msg: &Message, st: &mut State) {
    let h = msg.header();
    if h.message_type() != Type::Signal {
        return;
    }
    let iface = h.interface().map(|i| i.as_str()).unwrap_or("");
    let member = h.member().map(|m| m.as_str()).unwrap_or("");
    if iface == LOGIN_MANAGER && member == "PrepareForSleep" {
        let going = match msg.body().deserialize::<bool>() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("n9-powerd: PrepareForSleep: тело сигнала: {e}");
                return;
            }
        };
        if !st.lock_before_sleep {
            return;
        }
        match on_prepare(going) {
            Step::LockThenRelease => {
                lock_session(system);
                st.delay.fd.take();
                st.delay_released = true;
            }
            Step::Reacquire => {
                st.delay_released = false;
                if st.delay.fd.is_none() {
                    try_inhibit(system, &mut st.delay);
                }
            }
        }
        return;
    }
    if iface == DBUS_IFACE && member == "NameOwnerChanged" {
        let Ok((name, _old, new)) = msg.body().deserialize::<(String, String, String)>() else {
            return;
        };
        if name == POLKIT && !new.is_empty() {
            try_inhibit(system, &mut st.power);
            if st.lock_before_sleep && !st.delay_released {
                try_inhibit(system, &mut st.delay);
            }
        }
    }
}

/// Подписка в своём потоке, затем сигнал «готова». Итератор блокируется, горячего цикла нет.
fn pump_prepare(system: Connection, tx: Sender<Message>, ready: Sender<()>) {
    let proxy = match manager(&system) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("n9-powerd: PrepareForSleep: {e}");
            let _ = ready.send(());
            return;
        }
    };
    let iter = match proxy.receive_signal("PrepareForSleep") {
        Ok(it) => it,
        Err(e) => {
            eprintln!("n9-powerd: PrepareForSleep: {e}");
            let _ = ready.send(());
            return;
        }
    };
    let _ = ready.send(());
    drop(ready);
    for msg in iter {
        if tx.send(msg).is_err() {
            return;
        }
    }
}

fn pump_polkit(system: Connection, tx: Sender<Message>, ready: Sender<()>) {
    let iter = match polkit_rule().and_then(|rule| MessageIterator::for_match_rule(rule, &system, Some(16))) {
        Ok(it) => it,
        Err(e) => {
            eprintln!("n9-powerd: PolicyKit1: {e}");
            let _ = ready.send(());
            return;
        }
    };
    let _ = ready.send(());
    drop(ready);
    for item in iter {
        match item {
            Ok(msg) => {
                if tx.send(msg).is_err() {
                    return;
                }
            }
            Err(e) => {
                eprintln!("n9-powerd: PolicyKit1: {e}");
                return;
            }
        }
    }
}

fn run(system: Connection, lock_before_sleep: bool) -> zbus::Result<()> {
    let (tx, rx) = mpsc::channel::<Message>();
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    // Сначала подписки (потоки сами подтверждают AddMatch), потом Inhibit.
    let sys_prepare = system.clone();
    let tx_prepare = tx.clone();
    let ready_prepare = ready_tx.clone();
    let mut readers = 0u8;
    if std::thread::Builder::new().name("sleep-prepare".into()).spawn(move || pump_prepare(sys_prepare, tx_prepare, ready_prepare)).is_ok() {
        readers += 1;
    } else {
        eprintln!("n9-powerd: поток PrepareForSleep не запущен");
    }
    let sys_polkit = system.clone();
    let tx_polkit = tx.clone();
    if std::thread::Builder::new().name("sleep-polkit".into()).spawn(move || pump_polkit(sys_polkit, tx_polkit, ready_tx)).is_ok() {
        readers += 1;
    } else {
        eprintln!("n9-powerd: поток PolicyKit1 не запущен");
    }
    for _ in 0..readers {
        let _ = ready_rx.recv();
    }
    drop(tx);

    let mut st = State {
        lock_before_sleep,
        power: Inhibitor::new("handle-power-key", "block", "Кнопку питания обрабатывает n9-powerd"),
        delay: Inhibitor::new("sleep", "delay", "блокировка до сна"),
        delay_released: false,
    };
    try_inhibit(&system, &mut st.power);
    if lock_before_sleep {
        try_inhibit(&system, &mut st.delay);
    }
    // Читатели держат Sender. Когда оба потока кончились, канал закроется.
    // fd кнопки не отпускаем: выход потока закрыл бы inhibitor, а демон ещё жив.
    while let Ok(msg) = rx.recv() {
        on_signal(&system, &msg, &mut st);
    }
    std::thread::park();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_maps_to_lock_or_reacquire() {
        assert_eq!(on_prepare(true), Step::LockThenRelease);
        assert_eq!(on_prepare(false), Step::Reacquire);
    }

    #[test]
    fn retry_inhibit_only_transient_names() {
        assert!(retry_inhibit("org.freedesktop.DBus.Error.AccessDenied"));
        assert!(retry_inhibit("org.freedesktop.DBus.Error.ServiceUnknown"));
        assert!(retry_inhibit("org.freedesktop.DBus.Error.NoReply"));
        assert!(!retry_inhibit("org.freedesktop.DBus.Error.InvalidArgs"));
        assert!(!retry_inhibit("org.freedesktop.DBus.Error.UnknownMethod"));
        assert!(!retry_inhibit("org.freedesktop.login1.NoSessionForPID"));
        assert!(!retry_inhibit(""));
    }

    #[test]
    fn session_path_auto_then_pid_then_none() {
        assert_eq!(session_lock_path(true, Some("/org/freedesktop/login1/session/_1")), Some(SESSION_AUTO));
        assert_eq!(session_lock_path(true, None), Some(SESSION_AUTO));
        assert_eq!(session_lock_path(true, Some("")), Some(SESSION_AUTO));
        assert_eq!(
            session_lock_path(false, Some("/org/freedesktop/login1/session/_1")),
            Some("/org/freedesktop/login1/session/_1")
        );
        assert_eq!(session_lock_path(false, Some("")), None);
        assert_eq!(session_lock_path(false, None), None);
    }

    #[test]
    fn inhibit_fail_line_names_pair() {
        let power = inhibit_fail_line("handle-power-key", "block", "org.freedesktop.DBus.Error.AccessDenied");
        assert_eq!(
            power,
            "n9-powerd: inhibitor handle-power-key/block не взят: org.freedesktop.DBus.Error.AccessDenied; нужно /usr/share/polkit-1/rules.d/50-n9-power.rules из пакета n9-powerd"
        );
        let delay = inhibit_fail_line("sleep", "delay", "org.freedesktop.DBus.Error.ServiceUnknown");
        assert!(delay.contains("sleep/delay"));
        assert!(delay.contains(RULES));
        assert_ne!(power, delay);
    }
}
