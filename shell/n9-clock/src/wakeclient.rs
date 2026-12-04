//! Связь с системным помощником n9-wakerd (org.n9.WakeAlarm1) и с n9-powerd/logind при звонке.
//! Всё в фоновых потоках: цикл демона остаётся на одном poll без таймаута.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};

pub const WAKE_NAME: &str = "org.n9.WakeAlarm1";
const WAKE_PATH: &str = "/org/n9/WakeAlarm";
pub const OWNER: &str = "n9-clock";
/// Просыпаться раньше срока, чтобы к звонку успели подняться сеть, звук и экран.
pub const LEAD_S: i64 = 20;
/// Если помощника нет (не установлен) — повторять редко.
const RETRY: Duration = Duration::from_secs(300);

/// Время пробуждения (мс unix) для ближайшего события в секундах: за LEAD_S до него, а если
/// до события меньше LEAD_S (или оно в прошлом) — в само событие. None -> 0 (снять).
pub fn wake_ms(next_event_s: Option<i64>, now_s: i64) -> i64 {
    match next_event_s {
        None => 0,
        Some(t) if t - LEAD_S > now_s => (t - LEAD_S) * 1000,
        Some(t) => t.max(1) * 1000,
    }
}

enum Msg {
    Set(i64),
    /// Помощник (пере)появился на шине — отправить последнее значение заново.
    Resend,
}

pub struct WakeClient {
    tx: Sender<Msg>,
    last: i64,
}

impl WakeClient {
    pub fn spawn() -> WakeClient {
        let (tx, rx) = channel::<Msg>();
        let tx2 = tx.clone();
        // Слежение за появлением имени помощника: после его перезапуска расписание пусто.
        let _ = std::thread::Builder::new().name("wake-watch".into()).spawn(move || watch(tx2));
        let _ = std::thread::Builder::new().name("wake-send".into()).spawn(move || {
            let mut want: i64 = 0;
            let mut dirty = false;
            let mut conn: Option<Connection> = None;
            loop {
                let wait = if dirty { RETRY } else { Duration::from_secs(u64::MAX / 4) };
                match rx.recv_timeout(wait) {
                    Ok(Msg::Set(v)) => {
                        want = v;
                        dirty = true;
                    }
                    Ok(Msg::Resend) => dirty = true,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if !dirty {
                    continue;
                }
                if conn.is_none() {
                    conn = Connection::system().ok();
                }
                let ok = conn.as_ref().is_some_and(|c| call_set(c, want).is_ok());
                if ok {
                    dirty = false;
                } else {
                    conn = None;
                }
            }
        });
        WakeClient { tx, last: i64::MIN }
    }

    /// Сообщить помощнику время пробуждения (0 — снять). Повторы одинакового значения глушатся.
    pub fn update(&mut self, ms: i64) {
        if ms != self.last {
            self.last = ms;
            let _ = self.tx.send(Msg::Set(ms));
        }
    }
}

fn call_set(c: &Connection, ms: i64) -> zbus::Result<()> {
    let p = Proxy::new(c, WAKE_NAME, WAKE_PATH, WAKE_NAME)?;
    p.call::<_, _, ()>("Set", &(OWNER, ms))
}

fn watch(tx: Sender<Msg>) {
    let Ok(conn) = Connection::system() else { return };
    let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(&conn) else { return };
    let Ok(it) = dbus.receive_name_owner_changed_with_args(&[(0, WAKE_NAME)]) else { return };
    for sig in it {
        if let Ok(a) = sig.args() {
            if a.new_owner().is_some() && tx.send(Msg::Resend).is_err() {
                return;
            }
        }
    }
}

/// Запуск окна звонка: включить экран (n9-powerd) и не дать системе заснуть (logind block sleep:idle),
/// пока звонит. Поток живёт до конца процесса и держит inhibitor-дескриптор.
pub fn ring_started() {
    let _ = std::thread::Builder::new().name("ring-power".into()).spawn(|| {
        if let Ok(s) = Connection::session() {
            let r = Proxy::new(&s, "org.n9.Power1", "/org/n9/Power", "org.n9.Power1").and_then(|p| p.call::<_, _, ()>("ScreenOn", &()));
            if let Err(e) = r {
                eprintln!("n9-clock: ScreenOn: {e}");
            }
        }
        let _fd: Option<zbus::zvariant::OwnedFd> = Connection::system()
            .and_then(|c| {
                Proxy::new(&c, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager")
                    .and_then(|p| p.call("Inhibit", &("sleep:idle", "n9-clock", "Звонит будильник", "block")))
            })
            .map_err(|e| eprintln!("n9-clock: inhibitor не взят: {e}"))
            .ok();
        loop {
            std::thread::park();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_clears() {
        assert_eq!(wake_ms(None, 1000), 0);
    }

    #[test]
    fn far_event_wakes_with_lead() {
        assert_eq!(wake_ms(Some(10_000), 1000), (10_000 - LEAD_S) * 1000);
    }

    #[test]
    fn near_or_past_event_wakes_at_event() {
        assert_eq!(wake_ms(Some(1000 + LEAD_S), 1000), (1000 + LEAD_S) * 1000);
        assert_eq!(wake_ms(Some(1005), 1000), 1_005_000);
        assert_eq!(wake_ms(Some(900), 1000), 900_000);
    }

    #[test]
    fn nonpositive_event_never_zero() {
        // 0 означает «снять», поэтому реальное событие не должно давать 0
        assert_eq!(wake_ms(Some(0), 1000), 1000);
        assert_eq!(wake_ms(Some(-5), 1000), 1000);
    }
}
