//! Уведомление о пропущенном вызове.
//! Клиент `org.freedesktop.Notifications` 1.2. Имя сервиса не занимаем.
//! Живую шину вызываем только из `MissedNotifier::session`. Тесты — `mock`.

use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::Value;

const DEST: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const IFACE: &str = "org.freedesktop.Notifications";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissedNote {
    pub summary: String,
    pub body: String,
}

/// Имя и номер уже для показа (не сырой журнал). Пустые — «Неизвестный номер».
pub fn build(name: &str, number: &str) -> MissedNote {
    let name = name.trim();
    let number = number.trim();
    let body = match (name.is_empty(), number.is_empty()) {
        (true, true) => "Неизвестный номер".to_string(),
        (true, false) => number.to_string(),
        (false, true) => name.to_string(),
        (false, false) => format!("{name}\n{number}"),
    };
    MissedNote {
        summary: "Пропущенный вызов".into(),
        body,
    }
}

enum Backend {
    Mock { next_id: u32 },
    Live { proxy: Proxy<'static> },
}

pub struct MissedNotifier {
    backend: Backend,
    sent: Vec<MissedNote>,
}

impl MissedNotifier {
    pub fn mock() -> Self {
        Self {
            backend: Backend::Mock { next_id: 0 },
            sent: Vec::new(),
        }
    }

    /// Сессионная шина. Ошибка строкой, если шины нет. Не паниковать.
    pub fn session() -> Result<Self, String> {
        let conn = Connection::session().map_err(|e| format!("нет сессионной шины: {e}"))?;
        let proxy = Proxy::new(&conn, DEST, PATH, IFACE)
            .map_err(|e| format!("прокси уведомлений: {e}"))?;
        Ok(Self {
            backend: Backend::Live { proxy },
            sent: Vec::new(),
        })
    }

    pub fn push(&mut self, note: &MissedNote) -> Result<u32, String> {
        let id = match &mut self.backend {
            Backend::Mock { next_id } => {
                // Connection::session только в session(). Здесь шины нет.
                *next_id = next_id.saturating_add(1);
                *next_id
            }
            Backend::Live { proxy } => {
                let mut hints: HashMap<&str, Value> = HashMap::new();
                hints.insert("urgency", Value::U8(1));
                hints.insert("category", Value::from("call.missed"));
                hints.insert("desktop-entry", Value::from("n9-dialer"));
                let actions = vec!["open", "Открыть", "call", "Перезвонить"];
                proxy
                    .call(
                        "Notify",
                        &(
                            "Телефон",
                            0u32,
                            "",
                            note.summary.as_str(),
                            note.body.as_str(),
                            actions,
                            hints,
                            0i32,
                        ),
                    )
                    .map_err(|e| format!("Notify: {e}"))?
            }
        };
        self.sent.push(note.clone());
        Ok(id)
    }

    pub fn sent(&self) -> &[MissedNote] {
        &self.sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_variants() {
        let n = build("Айгерим", "+996 555 010 203");
        assert_eq!(n.summary, "Пропущенный вызов");
        assert_eq!(n.body, "Айгерим\n+996 555 010 203");
        assert_eq!(build("", "+996555010203").body, "+996555010203");
        assert_eq!(build("Мама", "").body, "Мама");
        assert_eq!(build("  ", "  ").body, "Неизвестный номер");
    }

    #[test]
    fn mock_does_not_touch_bus() {
        let mut n = MissedNotifier::mock();
        assert!(
            matches!(n.backend, Backend::Mock { next_id: 0 }),
            "mock() не вызывает Connection::session"
        );
        let note = build("Нурлан", "+996 555 010 204");
        assert_eq!(n.push(&note).unwrap(), 1);
        assert_eq!(n.push(&build("", "")).unwrap(), 2);
        assert_eq!(n.sent().len(), 2);
        assert_eq!(n.sent()[0].summary, "Пропущенный вызов");
        assert!(matches!(n.backend, Backend::Mock { next_id: 2 }));
    }
}
