//! Клиент org.freedesktop.Notifications 1.2 на сессионной шине.
//! Имя сервиса не занимаем: это не сервер уведомлений.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type as MsgType;
use zbus::zvariant::Value;
use zbus::MatchRule;

const BODY_CHARS: usize = 180;
const DEST: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const IFACE: &str = "org.freedesktop.Notifications";

enum Backend {
    Mock { next_id: u32 },
    Live { proxy: Proxy<'static>, rx: Receiver<(u32, String)> },
}

pub struct Notifier {
    backend: Backend,
    peers: HashMap<u32, String>,
    sent: Vec<(String, String)>,
    actions: VecDeque<(u32, String)>,
}

impl Notifier {
    pub fn mock() -> Self {
        Self {
            backend: Backend::Mock { next_id: 0 },
            peers: HashMap::new(),
            sent: Vec::new(),
            actions: VecDeque::new(),
        }
    }

    /// Сессионная шина. Ошибка строкой, если шины нет. Не паниковать.
    pub fn session() -> Result<Self, String> {
        let conn = Connection::session().map_err(|e| format!("нет сессионной шины: {e}"))?;
        let proxy = Proxy::new(&conn, DEST, PATH, IFACE).map_err(|e| format!("прокси уведомлений: {e}"))?;
        let rx = listen_actions(&conn)?;
        Ok(Self {
            backend: Backend::Live { proxy, rx },
            peers: HashMap::new(),
            sent: Vec::new(),
            actions: VecDeque::new(),
        })
    }

    pub fn notify_sms(&mut self, peer: &str, title: &str, body: &str) -> Result<u32, String> {
        let body = clip_body(body);
        let id = self.send(title, &body)?;
        self.peers.insert(id, peer.to_string());
        self.sent.push((title.to_string(), body));
        Ok(id)
    }

    /// id → peer, чтобы демон знал, что открывать.
    pub fn peer_for(&self, id: u32) -> Option<&str> {
        self.peers.get(&id).map(String::as_str)
    }

    /// wait_ms=0 не блокирует. Возвращает (id, action_key) если пришло ActionInvoked.
    pub fn poll_action(&mut self, wait_ms: u64) -> Result<Option<(u32, String)>, String> {
        if let Some(ev) = self.actions.pop_front() {
            return Ok(Some(ev));
        }
        match &self.backend {
            Backend::Mock { .. } => Ok(None),
            Backend::Live { rx, .. } => recv_action(rx, wait_ms),
        }
    }

    /// Для тестов мока: (title, body) отправленных. body уже обрезан.
    pub fn sent(&self) -> Vec<(String, String)> {
        self.sent.clone()
    }

    /// Тестовая очередь ActionInvoked. Пока её не позвать, мок `poll_action` даёт None.
    pub fn push_action(&mut self, id: u32, key: String) {
        self.actions.push_back((id, key));
    }

    fn send(&mut self, title: &str, body: &str) -> Result<u32, String> {
        match &mut self.backend {
            Backend::Mock { next_id } => {
                *next_id = next_id.saturating_add(1);
                Ok(*next_id)
            }
            Backend::Live { proxy, .. } => {
                let mut hints: HashMap<&str, Value> = HashMap::new();
                hints.insert("urgency", Value::U8(1));
                hints.insert("category", Value::from("im.received"));
                let actions = vec!["open", "Открыть"];
                proxy
                    .call("Notify", &("n9-sms", 0u32, "", title, body, actions, hints, 0i32))
                    .map_err(|e| format!("Notify: {e}"))
            }
        }
    }
}

/// true только для входящего, которого нет в чёрном списке.
/// Звать ли `notify_sms`, решает демон: здесь только предикат.
pub fn allow_incoming(outgoing: bool, blocked: bool) -> bool {
    !outgoing && !blocked
}

/// Обрезка по границе символа, не по байту в середине UTF-8.
fn clip_body(body: &str) -> String {
    let mut n = 0;
    for (i, _) in body.char_indices() {
        if n == BODY_CHARS {
            return body[..i].to_string();
        }
        n += 1;
    }
    body.to_string()
}

fn listen_actions(conn: &Connection) -> Result<Receiver<(u32, String)>, String> {
    let rule = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .interface(IFACE)
        .map_err(|e| e.to_string())?
        .member("ActionInvoked")
        .map_err(|e| e.to_string())?
        .path(PATH)
        .map_err(|e| e.to_string())?
        .build();
    let iter = MessageIterator::for_match_rule(rule, conn, Some(32)).map_err(|e| format!("ActionInvoked: {e}"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("n9-sms-notify".into())
        .spawn(move || {
            for msg in iter.flatten() {
                let Ok((id, key)) = msg.body().deserialize::<(u32, String)>() else { continue };
                if tx.send((id, key)).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| format!("поток уведомлений: {e}"))?;
    Ok(rx)
}

fn recv_action(rx: &Receiver<(u32, String)>, wait_ms: u64) -> Result<Option<(u32, String)>, String> {
    if wait_ms == 0 {
        return match rx.try_recv() {
            Ok(v) => Ok(Some(v)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("канал уведомлений закрыт".into()),
        };
    }
    match rx.recv_timeout(Duration::from_millis(wait_ms)) {
        Ok(v) => Ok(Some(v)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(RecvTimeoutError::Disconnected) => Err("канал уведомлений закрыт".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_id_peer_and_cyrillic_clip() {
        let mut n = Notifier::mock();
        let id = n.notify_sms("+996555111222", "+996 555 111 222", "Привет").unwrap();
        assert_eq!(id, 1);
        assert_eq!(n.peer_for(id), Some("+996555111222"));
        assert_eq!(n.peer_for(0), None);
        assert_eq!(n.sent(), vec![("+996 555 111 222".into(), "Привет".into())]);

        let long = "я".repeat(200);
        let id2 = n.notify_sms("+996555111222", "номер", &long).unwrap();
        assert_eq!(id2, 2);
        let body = n.sent()[1].1.clone();
        assert_eq!(body.chars().count(), 180);
        assert_eq!(body, "я".repeat(180));
        assert!(body.is_char_boundary(body.len()));

        let mut edge = "a".repeat(179);
        edge.push('я');
        edge.push('!');
        n.notify_sms("+996555111222", "t", &edge).unwrap();
        let cut = &n.sent()[2].1;
        assert_eq!(cut.chars().count(), 180);
        assert!(cut.ends_with('я'));
        assert!(!cut.contains('!'));

        assert!(n.poll_action(0).unwrap().is_none());
        n.push_action(id, "open".into());
        n.push_action(id2, "default".into());
        assert_eq!(n.poll_action(0).unwrap(), Some((id, "open".into())));
        assert_eq!(n.poll_action(0).unwrap(), Some((id2, "default".into())));
        assert!(n.poll_action(0).unwrap().is_none());
    }

    #[test]
    fn allow_incoming_only_unblocked() {
        assert!(allow_incoming(false, false));
        assert!(!allow_incoming(false, true));
        assert!(!allow_incoming(true, false));
        assert!(!allow_incoming(true, true));
    }
}
