//! Наблюдение за звонками ModemManager (системная шина) — только чтение.
use crate::logic::CallState;
use crate::msg::Msg;
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::time::Duration;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::MatchRule;

type Managed = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// Сводка состояний MM Call.State: 1 dialing, 2 ringing-out, 3 ringing-in, 4 active, 5 held, 6 waiting, 7 terminated.
pub fn summarize(states: &[u32]) -> CallState {
    if states.iter().any(|s| *s == 3 || *s == 6) {
        CallState::Ringing
    } else if states.iter().any(|s| matches!(*s, 1 | 2 | 4 | 5)) {
        CallState::Active
    } else {
        CallState::None
    }
}

fn fetch(conn: &Connection) -> zbus::Result<CallState> {
    let p = Proxy::new(
        conn,
        "org.freedesktop.ModemManager1",
        "/org/freedesktop/ModemManager1",
        "org.freedesktop.DBus.ObjectManager",
    )?;
    let m: Managed = p.call("GetManagedObjects", &())?;
    let mut states = Vec::new();
    for ifs in m.values() {
        if let Some(props) = ifs.get("org.freedesktop.ModemManager1.Call") {
            if let Some(v) = props.get("State") {
                if let Ok(s) = u32::try_from(v.clone()) {
                    states.push(s);
                }
            }
        }
    }
    Ok(summarize(&states))
}

pub fn spawn(tx: Sender<Msg>) {
    std::thread::Builder::new().name("calls".into()).spawn(move || run(tx)).ok();
}

fn run(tx: Sender<Msg>) {
    let mut last = CallState::None;
    loop {
        let Ok(conn) = Connection::system() else {
            std::thread::sleep(Duration::from_secs(10));
            continue;
        };
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.ModemManager1")
            .ok()
            .map(|b| b.build());
        let Some(rule) = rule else { return };
        let Ok(iter) = MessageIterator::for_match_rule(rule, &conn, Some(64)) else {
            std::thread::sleep(Duration::from_secs(10));
            continue;
        };
        // Первичное состояние (ModemManager мог быть ещё не запущен — тогда просто ждём).
        let update = |conn: &Connection, last: &mut CallState| {
            if let Ok(s) = fetch(conn) {
                if s != *last {
                    *last = s;
                    let _ = tx.send(Msg::Call(s));
                }
            }
        };
        update(&conn, &mut last);
        for _msg in iter {
            update(&conn, &mut last);
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn summary() {
        assert_eq!(summarize(&[]), CallState::None);
        assert_eq!(summarize(&[7]), CallState::None);
        assert_eq!(summarize(&[3]), CallState::Ringing);
        assert_eq!(summarize(&[4, 6]), CallState::Ringing);
        assert_eq!(summarize(&[2]), CallState::Active);
        assert_eq!(summarize(&[4, 7]), CallState::Active);
    }

    #[test]
    fn summarize_call_states() {
        assert_eq!(summarize(&[]), CallState::None);
        assert_eq!(summarize(&[7]), CallState::None);
        assert_eq!(summarize(&[7, 7]), CallState::None);
        for s in [1u32, 2, 4, 5] {
            assert_eq!(summarize(&[s]), CallState::Active, "state {s}");
        }
        assert_eq!(summarize(&[3]), CallState::Ringing);
        assert_eq!(summarize(&[6]), CallState::Ringing);
        // Входящий важнее активного: громкость глушит, а не прибавляет.
        assert_eq!(summarize(&[3, 4]), CallState::Ringing);
        assert_eq!(summarize(&[4, 3]), CallState::Ringing);
        assert_eq!(summarize(&[6, 4, 7]), CallState::Ringing);
    }
}
