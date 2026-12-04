//! n9-wakerd — маленький системный помощник: будит телефон из сна по заказу пользовательских служб.
//!
//! Запускается от отдельного пользователя n9-wake с единственным правом CAP_WAKE_ALARM
//! (см. packaging/). Шина: системная, имя org.n9.WakeAlarm1, путь /org/n9/WakeAlarm.
//! Доступ — политикой D-Bus (packaging/org.n9.WakeAlarm1.conf): вызывать может root и пользователь сессии.
//!   Set(owner s, when_ms x)  — поставить пробуждение владельца на unix-время в мс UTC (0 = снять)
//!   Clear(owner s)           — снять
//!   List() -> a(sx)          — текущее расписание
//!   свойство Next x          — ближайшее время, 0 — нет
//!   сигнал Fired(owner s, when_ms x) — срок наступил (система проснулась или бодрствует)
//! Одно ядерное устройство: timerfd CLOCK_REALTIME_ALARM на минимум по владельцам. Простой = 0 работы (poll).
//! После срабатывания держит logind-inhibitor sleep:idle (block) HOLD_S секунд, чтобы система не
//! заснула снова, пока пользовательская служба показывает звонок.

mod sched;
mod timer;

use sched::Schedule;
use std::os::fd::RawFd;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zbus::object_server::SignalEmitter;

const PATH: &str = "/org/n9/WakeAlarm";
const NAME: &str = "org.n9.WakeAlarm1";
const HOLD_S: u64 = 120;
const EX_CONFIG: i32 = 78;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Shared {
    sched: Mutex<Schedule>,
    efd: RawFd,
}

impl Shared {
    fn poke(&self) {
        let one: u64 = 1;
        unsafe { libc::write(self.efd, &one as *const u64 as *const _, 8) };
    }
}

struct Iface(Arc<Shared>);

#[zbus::interface(name = "org.n9.WakeAlarm1")]
impl Iface {
    fn set(&self, owner: &str, when_ms: i64) -> zbus::fdo::Result<()> {
        lock(&self.0.sched).set(owner, when_ms, now_ms()).map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;
        self.0.poke();
        Ok(())
    }
    fn clear(&self, owner: &str) {
        lock(&self.0.sched).clear(owner);
        self.0.poke();
    }
    fn list(&self) -> Vec<(String, i64)> {
        lock(&self.0.sched).list()
    }
    #[zbus(property)]
    fn next(&self) -> i64 {
        lock(&self.0.sched).next()
    }
    #[zbus(signal)]
    async fn fired(emitter: &SignalEmitter<'_>, owner: &str, when_ms: i64) -> zbus::Result<()>;
}

fn take_inhibitor(conn: &zbus::blocking::Connection) -> Option<zbus::zvariant::OwnedFd> {
    zbus::blocking::Proxy::new(conn, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager")
        .and_then(|p| p.call("Inhibit", &("sleep:idle", "n9-wakerd", "Пробуждение по будильнику", "block")))
        .map_err(|e| eprintln!("n9-wakerd: inhibitor не взят: {e}"))
        .ok()
}

fn main() {
    // N9_WAKERD_TEST_CLOCK=realtime — только для стенда без CAP_WAKE_ALARM (сон не будит).
    let clock = if std::env::var("N9_WAKERD_TEST_CLOCK").as_deref() == Ok("realtime") { libc::CLOCK_REALTIME } else { libc::CLOCK_REALTIME_ALARM };
    let tm = match timer::Timer::new(clock) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("n9-wakerd: timerfd_create(CLOCK_REALTIME_ALARM): {e}. Нужен CAP_WAKE_ALARM (AmbientCapabilities в юните).");
            std::process::exit(EX_CONFIG);
        }
    };
    let efd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if efd < 0 {
        eprintln!("n9-wakerd: eventfd: {}", std::io::Error::last_os_error());
        std::process::exit(1);
    }
    let shared = Arc::new(Shared { sched: Mutex::new(Schedule::default()), efd });
    let conn = match zbus::blocking::connection::Builder::system()
        .and_then(|b| b.name(NAME))
        .and_then(|b| b.serve_at(PATH, Iface(shared.clone())))
        .and_then(|b| b.build())
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("n9-wakerd: системная шина / имя {NAME}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("n9-wakerd: старт, имя {NAME}");
    let mut hold: Option<(zbus::zvariant::OwnedFd, Instant)> = None;
    let mut armed: i64 = -1;
    loop {
        // сработавшее: сигнал + inhibitor
        let due = lock(&shared.sched).take_due(now_ms());
        if !due.is_empty() {
            for (owner, t) in &due {
                eprintln!("n9-wakerd: срок {owner} {t}");
                if let Err(e) = conn.emit_signal(None::<&str>, PATH, NAME, "Fired", &(owner.as_str(), *t)) {
                    eprintln!("n9-wakerd: сигнал Fired: {e}");
                }
            }
            let until = Instant::now() + Duration::from_secs(HOLD_S);
            match hold.take() {
                Some((fd, _)) => hold = Some((fd, until)),
                None => hold = take_inhibitor(&conn).map(|fd| (fd, until)),
            }
        }
        if let Some((_, until)) = &hold {
            if Instant::now() >= *until {
                hold = None;
            }
        }
        let next = lock(&shared.sched).next();
        if next != armed || !due.is_empty() {
            tm.arm(next);
            armed = next;
        }
        let timeout = match &hold {
            Some((_, until)) => until.saturating_duration_since(Instant::now()).as_millis().min(i32::MAX as u128) as i32 + 1,
            None => -1,
        };
        let mut fds = [
            libc::pollfd { fd: tm.fd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: efd, events: libc::POLLIN, revents: 0 },
        ];
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
        if r < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            std::thread::sleep(Duration::from_secs(1));
        }
        if fds[0].revents != 0 {
            // ECANCELED (часы переведены) тоже ведёт к пересчёту: take_due выше сравнит с новым временем
            let _ = tm.read();
            armed = -1;
        }
        if fds[1].revents != 0 {
            let mut b = [0u8; 8];
            unsafe { libc::read(efd, b.as_mut_ptr() as *mut _, 8) };
        }
    }
}
