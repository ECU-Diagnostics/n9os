//! Своя sqlite: сообщения и беседы. Путь передаёт вызывающий, каталог создаём сами.

use crate::model::{Conversation, Message, MmSms, status_from_delivery};
use crate::phone;
use crate::timefmt::{self, parse_mm_timestamp};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY,
  peer TEXT NOT NULL,
  body TEXT NOT NULL,
  ts_ms INTEGER NOT NULL,
  outgoing INTEGER NOT NULL,
  read INTEGER NOT NULL,
  mm_path TEXT,
  status TEXT NOT NULL,
  msg_ref INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_mm_path ON messages(mm_path) WHERE mm_path IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_peer_ts ON messages(peer, ts_ms);
CREATE TABLE IF NOT EXISTS parts (
  id INTEGER PRIMARY KEY,
  message_id INTEGER NOT NULL,
  mime TEXT NOT NULL,
  name TEXT NOT NULL,
  bytes INTEGER NOT NULL
);
";

/// Допуск по времени, в котором запись с тем же путём и номером считается тем же SMS.
const SAME_MSG_MS: i64 = 5 * 60 * 1000;

const MSG_COLS: &str = "id, peer, body, ts_ms, outgoing, read, mm_path, status";

#[derive(Debug)]
pub enum StoreError {
    Db(String),
    Io(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Db(s) | Self::Io(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for StoreError {}

fn messages_have_msg_ref(conn: &Connection) -> Result<bool, StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(messages)").map_err(db)?;
    let names = stmt.query_map(params![], |row| row.get::<_, String>(1)).map_err(db)?;
    for name in names {
        if name.map_err(db)? == "msg_ref" {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Старая база без `msg_ref`. Ошибка ALTER не роняет процесс.
fn ensure_msg_ref(conn: &Connection) -> bool {
    match messages_have_msg_ref(conn) {
        Ok(true) => true,
        Ok(false) => match conn.execute(
            "ALTER TABLE messages ADD COLUMN msg_ref INTEGER NOT NULL DEFAULT 0",
            params![],
        ) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("n9-sms: не добавил msg_ref: {e}");
                false
            }
        },
        Err(e) => {
            eprintln!("n9-sms: не проверил msg_ref: {e}");
            false
        }
    }
}

fn db(e: rusqlite::Error) -> StoreError {
    let msg = e.to_string();
    if msg.contains("UNIQUE") {
        StoreError::Db(format!("mm_path уже есть: {msg}"))
    } else {
        StoreError::Db(msg)
    }
}

/// Вложение MMS. В sqlite только размер, не байты файла.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub id: i64,
    pub message_id: i64,
    pub mime: String,
    pub name: String,
    pub bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPart {
    pub mime: String,
    pub name: String,
    pub bytes: i64,
}

pub struct Store {
    conn: Connection,
    names: HashMap<String, String>,
    has_msg_ref: bool,
}

impl Store {
    /// Файл sqlite. Родительский каталог создаётся. WAL, busy_timeout 3 с.
    pub fn open_path(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| StoreError::Io(format!("не создал каталог {}: {e}", parent.display())))?;
            }
        }
        let conn = Connection::open(path).map_err(db)?;
        conn.busy_timeout(Duration::from_secs(3)).map_err(db)?;
        conn.pragma_update(None, "journal_mode", "WAL").map_err(db)?;
        conn.execute_batch(SCHEMA).map_err(db)?;
        let has_msg_ref = ensure_msg_ref(&conn);
        Ok(Store { conn, names: HashMap::new(), has_msg_ref })
    }

    pub fn open_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory().map_err(db)?;
        conn.busy_timeout(Duration::from_secs(3)).map_err(db)?;
        conn.execute_batch(SCHEMA).map_err(db)?;
        let has_msg_ref = ensure_msg_ref(&conn);
        Ok(Store { conn, names: HashMap::new(), has_msg_ref })
    }

    pub fn insert(
        &mut self,
        peer: &str,
        body: &str,
        ts_ms: i64,
        outgoing: bool,
        read: bool,
        mm_path: Option<&str>,
        status: &str,
    ) -> Result<Message, StoreError> {
        let peer = phone::normalize(peer);
        if peer.is_empty() {
            return Err(StoreError::Db("пустой номер".into()));
        }
        self.conn
            .execute(
                "INSERT INTO messages (peer, body, ts_ms, outgoing, read, mm_path, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![peer, body, ts_ms, outgoing as i64, read as i64, mm_path, status],
            )
            .map_err(db)?;
        Ok(Message {
            id: self.conn.last_insert_rowid(),
            peer,
            body: body.to_string(),
            ts_ms,
            outgoing,
            read,
            mm_path: mm_path.map(str::to_string),
            status: status.to_string(),
        })
    }

    /// Полное SMS. Неполное (`!is_complete`) и status report не пишутся: `Ok(None)`.
    ///
    /// Новый `mm_path` — вставка. Тот же путь и тот же текст — `Ok(None)`.
    /// Тот же путь, но текст дописали — обновить body/ts/status, вернуть `Some`
    /// (новое это уведомление или нет, решают снаружи).
    /// Входящее новое: `read=false`, `status="received"`, `outgoing=false`.
    /// Исходящее (`is_outgoing`): `read=true`, `status="sent"`, `outgoing=true`,
    /// `Ok(Some)` только если путь новый (повтор того же текста — `None`).
    /// Пустой номер — `Ok(None)`. Время: `parse_mm_timestamp`, иначе `now_ms`.
    pub fn upsert_mm(&mut self, sms: &MmSms) -> Result<Option<Message>, StoreError> {
        if !sms.is_complete() || sms.is_status_report() {
            return Ok(None);
        }
        let peer = phone::normalize(&sms.number);
        if peer.is_empty() {
            return Ok(None);
        }
        let ts = parse_mm_timestamp(&sms.timestamp).unwrap_or_else(timefmt::now_ms);
        let outgoing = sms.is_outgoing();
        let (read, status) = if outgoing { (true, "sent") } else { (false, "received") };
        if !sms.path.is_empty() {
            if let Some(existing) = self.by_mm_path(&sms.path)? {
                // Путь SMS у ModemManager — счётчик процесса: после перезапуска MM или
                // перезагрузки `SMS/0` выдаётся заново другому сообщению. То же сообщение —
                // тот же номер и то же время (допуск SAME_MSG_MS); иначе путь освобождаем
                // у старой записи (она остаётся в истории) и вставляем новую.
                let same = phone::normalize(&existing.peer) == peer
                    && (existing.ts_ms - ts).abs() <= SAME_MSG_MS;
                if same {
                    if existing.body == sms.text {
                        return Ok(None);
                    }
                    self.conn
                        .execute(
                            "UPDATE messages SET body=?1, ts_ms=?2, outgoing=?3, status=?4 WHERE id=?5",
                            params![sms.text, ts, outgoing as i64, status, existing.id],
                        )
                        .map_err(db)?;
                    return Ok(Some(self.by_id(existing.id)?));
                }
                self.conn
                    .execute("UPDATE messages SET mm_path=NULL WHERE id=?1", params![existing.id])
                    .map_err(db)?;
            }
        }
        let path = if sms.path.is_empty() { None } else { Some(sms.path.as_str()) };
        self.insert(&peer, &sms.text, ts, outgoing, read, path, status).map(Some)
    }

    /// Записать путь модема и TP-MR исходящего. Без колонки `msg_ref` — Err.
    pub fn note_submit_ref(&mut self, id: i64, mm_path: &str, message_reference: u32) -> Result<(), StoreError> {
        if !self.has_msg_ref {
            return Err(StoreError::Db("нет колонки msg_ref".into()));
        }
        let n = self
            .conn
            .execute(
                "UPDATE messages SET mm_path=?1, msg_ref=?2 WHERE id=?3",
                params![mm_path, message_reference as i64, id],
            )
            .map_err(db)?;
        if n == 0 {
            let exists: Option<i64> = self
                .conn
                .query_row("SELECT id FROM messages WHERE id=?1", params![id], |row| row.get(0))
                .optional()
                .map_err(db)?;
            if exists.is_none() {
                return Err(StoreError::Db("нет сообщения".into()));
            }
        }
        Ok(())
    }

    /// Квитанция оператора. `true` только если статус строки сменился.
    /// reference 0 и временный `MMSmsDeliveryState` — `Ok(false)`, строку не трогаем.
    /// Номер сравнивается через `phone::normalize` целиком, без хвоста.
    pub fn apply_status_report(
        &mut self,
        number: &str,
        message_reference: u32,
        delivery_state: u32,
    ) -> Result<bool, StoreError> {
        if message_reference == 0 {
            return Ok(false);
        }
        let Some(next) = status_from_delivery(delivery_state) else {
            return Ok(false);
        };
        if !self.has_msg_ref {
            return Err(StoreError::Db("нет колонки msg_ref".into()));
        }
        let want = phone::normalize(number);
        if want.is_empty() {
            return Ok(false);
        }
        let found = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, peer, status FROM messages
                     WHERE outgoing = 1 AND msg_ref = ?1
                     ORDER BY ts_ms DESC, id DESC",
                )
                .map_err(db)?;
            let rows = stmt
                .query_map(params![message_reference as i64], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
                })
                .map_err(db)?;
            let mut found: Option<(i64, String)> = None;
            for row in rows {
                let (id, peer, status) = row.map_err(db)?;
                if phone::normalize(&peer) == want {
                    found = Some((id, status));
                    break;
                }
            }
            found
        };
        let Some((id, current)) = found else {
            return Ok(false);
        };
        if current == next {
            return Ok(false);
        }
        self.set_status(id, next)?;
        Ok(true)
    }

    pub fn add_parts(&mut self, message_id: i64, parts: &[NewPart]) -> Result<(), StoreError> {
        if parts.iter().any(|part| part.name.is_empty()) {
            return Err(StoreError::Db("пустое имя".into()));
        }
        let tx = self.conn.transaction().map_err(db)?;
        for part in parts {
            tx.execute(
                "INSERT INTO parts (message_id, mime, name, bytes) VALUES (?1, ?2, ?3, ?4)",
                params![message_id, part.mime, part.name, part.bytes],
            )
            .map_err(db)?;
        }
        tx.commit().map_err(db)?;
        Ok(())
    }

    pub fn parts_for(&self, message_id: i64) -> Result<Vec<Part>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, message_id, mime, name, bytes FROM parts
                 WHERE message_id = ?1 ORDER BY id ASC",
            )
            .map_err(db)?;
        let rows = stmt.query_map(params![message_id], map_part).map_err(db)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(db)?);
        }
        Ok(out)
    }

    pub fn set_status(&mut self, id: i64, status: &str) -> Result<(), StoreError> {
        self.conn
            .execute("UPDATE messages SET status=?1 WHERE id=?2", params![status, id])
            .map_err(db)?;
        Ok(())
    }

    /// Пометить беседу прочитанной. `peer` нормализуется.
    pub fn mark_read(&mut self, peer: &str) -> Result<(), StoreError> {
        let peer = phone::normalize(peer);
        self.conn
            .execute("UPDATE messages SET read=1 WHERE peer=?1", params![peer])
            .map_err(db)?;
        Ok(())
    }

    pub fn conversations(&self) -> Result<Vec<Conversation>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT m.peer,
                        (SELECT body FROM messages m2
                          WHERE m2.peer = m.peer
                          ORDER BY m2.ts_ms DESC, m2.id DESC LIMIT 1),
                        MAX(m.ts_ms),
                        COALESCE(SUM(CASE WHEN m.outgoing = 0 AND m.read = 0 THEN 1 ELSE 0 END), 0),
                        (SELECT outgoing FROM messages m2
                          WHERE m2.peer = m.peer
                          ORDER BY m2.ts_ms DESC, m2.id DESC LIMIT 1)
                 FROM messages m
                 GROUP BY m.peer
                 ORDER BY MAX(m.ts_ms) DESC, m.peer ASC",
            )
            .map_err(db)?;
        let rows = stmt.query_map(params![], map_conv).map_err(db)?;
        let mut out = Vec::new();
        for row in rows {
            let mut c = row.map_err(db)?;
            if let Some(name) = self.names.get(&c.peer) {
                if !name.is_empty() {
                    c.title = name.clone();
                }
            }
            out.push(c);
        }
        Ok(out)
    }

    /// Прочитать vCard один раз. Повторный вызов заменяет карту. Тесты базы это не зовут.
    pub fn load_contact_names(&mut self) {
        self.names = crate::names::load();
    }

    pub fn display_name(&self, peer: &str) -> String {
        let key = phone::normalize(peer);
        self.names
            .get(&key)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| phone::display(&key))
    }

    /// Сообщения беседы по возрастанию `(ts_ms, id)`. `peer` нормализуется.
    pub fn messages(&self, peer: &str) -> Result<Vec<Message>, StoreError> {
        let peer = phone::normalize(peer);
        let sql = format!("SELECT {MSG_COLS} FROM messages WHERE peer=?1 ORDER BY ts_ms ASC, id ASC");
        let mut stmt = self.conn.prepare(&sql).map_err(db)?;
        let rows = stmt.query_map(params![peer], map_msg).map_err(db)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(db)?);
        }
        Ok(out)
    }

    pub fn has_mm_path(&self, path: &str) -> Result<bool, StoreError> {
        Ok(self.by_mm_path(path)?.is_some())
    }

    /// Демо-переписка. Если в базе уже есть строки — ничего не делает.
    pub fn seed_demo(&mut self) -> Result<(), StoreError> {
        use crate::model::demo::{LONG_RU, PEER_ANYA, PEER_MAMA, PEER_OK};
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM messages", params![], |r| r.get(0))
            .map_err(db)?;
        if n > 0 {
            return Ok(());
        }
        let now = crate::timefmt::DEMO_NOW_MS;
        self.insert(PEER_MAMA, "Как дела?", now - 26 * 3_600_000, false, true, Some("mm/mama/1"), "received")?;
        self.insert(
            PEER_MAMA,
            "Купи хлеб, пожалуйста",
            now - 5 * 60_000,
            false,
            false,
            Some("mm/mama/2"),
            "received",
        )?;
        self.insert(PEER_MAMA, "Хорошо, зайду после работы", now - 2 * 60_000, true, true, None, "sent")?;
        self.insert(PEER_ANYA, LONG_RU, now - 3_600_000, false, false, Some("mm/anya/1"), "received")?;
        self.insert(PEER_OK, "Ок", now - 2 * 86_400_000, false, true, Some("mm/ok/1"), "received")?;
        Ok(())
    }

    fn by_id(&self, id: i64) -> Result<Message, StoreError> {
        let sql = format!("SELECT {MSG_COLS} FROM messages WHERE id=?1");
        self.conn.query_row(&sql, params![id], map_msg).map_err(db)
    }

    fn by_mm_path(&self, path: &str) -> Result<Option<Message>, StoreError> {
        let sql = format!("SELECT {MSG_COLS} FROM messages WHERE mm_path=?1");
        self.conn.query_row(&sql, params![path], map_msg).optional().map_err(db)
    }
}

/// `N9_SMS_DB`, иначе `$HOME/.local/share/n9/sms/sms.db`.
pub fn default_path() -> PathBuf {
    if let Ok(p) = std::env::var("N9_SMS_DB") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".local/share/n9/sms/sms.db"),
        _ => PathBuf::from(".local/share/n9/sms/sms.db"),
    }
}

fn map_part(row: &rusqlite::Row<'_>) -> rusqlite::Result<Part> {
    Ok(Part {
        id: row.get(0)?,
        message_id: row.get(1)?,
        mime: row.get(2)?,
        name: row.get(3)?,
        bytes: row.get(4)?,
    })
}

fn map_msg(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: row.get(0)?,
        peer: row.get(1)?,
        body: row.get(2)?,
        ts_ms: row.get(3)?,
        outgoing: row.get::<_, i64>(4)? != 0,
        read: row.get::<_, i64>(5)? != 0,
        mm_path: row.get(6)?,
        status: row.get(7)?,
    })
}

fn map_conv(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    let peer: String = row.get(0)?;
    let title = phone::display(&peer);
    let unread: i64 = row.get(3)?;
    Ok(Conversation {
        peer,
        title,
        last_body: row.get(1)?,
        last_ts_ms: row.get(2)?,
        unread: unread.max(0) as u32,
        last_outgoing: row.get::<_, i64>(4)? != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        demo, MmSms, PDU_DELIVER, PDU_STATUS_REPORT, PDU_SUBMIT, STATE_RECEIVED, STATE_RECEIVING, STATE_SENT,
    };
    use crate::timefmt::{parse_mm_timestamp, DEMO_NOW_MS};

    fn sms(path: &str, number: &str, text: &str, state: u32, pdu: u32, timestamp: &str) -> MmSms {
        MmSms {
            path: path.into(),
            number: number.into(),
            text: text.into(),
            data: Vec::new(),
            state,
            pdu_type: pdu,
            timestamp: timestamp.into(),
            message_reference: 0,
            delivery_state: 0,
            smsc: String::new(),
        }
    }

    #[test]
    fn two_spellings_one_conversation() {
        let mut s = Store::open_memory().unwrap();
        s.insert("0555 111 222", "Как дела?", 1_000, false, false, None, "received")
            .unwrap();
        s.insert(demo::PEER_MAMA, "Ок", 2_000, true, true, None, "sent").unwrap();
        let c = s.conversations().unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].peer, demo::PEER_MAMA);
        assert_eq!(c[0].title, "+996 555 111 222");
        assert_eq!(c[0].last_body, "Ок");
        assert!(c[0].last_outgoing);
        assert_eq!(c[0].last_ts_ms, 2_000);
        assert_eq!(c[0].unread, 1);
        assert_eq!(s.messages("0555111222").unwrap().len(), 2);
        assert_eq!(s.messages("+996 555 111 222").unwrap().len(), 2);
    }

    #[test]
    fn seed_demo_order_unread_and_idempotent() {
        let mut s = Store::open_memory().unwrap();
        s.seed_demo().unwrap();
        s.seed_demo().unwrap();
        let c = s.conversations().unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].peer, demo::PEER_MAMA);
        assert_eq!(c[1].peer, demo::PEER_ANYA);
        assert_eq!(c[2].peer, demo::PEER_OK);
        assert_eq!(c[0].title, "+996 555 111 222");
        assert_eq!(c[1].title, "+996 700 444 555");
        assert_eq!(c[2].title, "+996 777 888 999");
        assert_eq!(c[0].unread, 1);
        assert_eq!(c[1].unread, 1);
        assert_eq!(c[2].unread, 0);
        assert_eq!(c[0].last_body, "Хорошо, зайду после работы");
        assert!(c[0].last_outgoing);
        assert_eq!(c[0].last_ts_ms, DEMO_NOW_MS - 2 * 60_000);
        assert_eq!(c[1].last_body, demo::LONG_RU);
        assert!(!c[1].last_outgoing);
        assert_eq!(c[1].last_ts_ms, DEMO_NOW_MS - 3_600_000);
        assert_eq!(c[2].last_body, "Ок");
        assert!(!c[2].last_outgoing);
        assert_eq!(c[2].last_ts_ms, DEMO_NOW_MS - 2 * 86_400_000);

        let msgs = s.messages(demo::PEER_MAMA).unwrap();
        assert_eq!(msgs.len(), 3);
        assert!(msgs.windows(2).all(|w| (w[0].ts_ms, w[0].id) <= (w[1].ts_ms, w[1].id)));
        assert_eq!(msgs[0].body, "Как дела?");
        assert!(msgs[0].read && !msgs[0].outgoing);
        assert_eq!(msgs[0].mm_path.as_deref(), Some("mm/mama/1"));
        assert_eq!(msgs[1].body, "Купи хлеб, пожалуйста");
        assert!(!msgs[1].read && !msgs[1].outgoing);
        assert_eq!(msgs[2].body, "Хорошо, зайду после работы");
        assert!(msgs[2].outgoing && msgs[2].read && msgs[2].mm_path.is_none());
        assert_eq!(msgs[2].status, "sent");
        assert_eq!(s.messages(demo::PEER_ANYA).unwrap().len(), 1);
        assert_eq!(s.messages(demo::PEER_OK).unwrap().len(), 1);
    }

    #[test]
    fn upsert_receiving_received_repeat_and_text() {
        let mut s = Store::open_memory().unwrap();
        let path = "mm/mama/2";
        let ts1 = "2026-10-25T09:30:00Z";
        let mut incoming = sms(path, demo::PEER_MAMA, "Как дела?", STATE_RECEIVING, PDU_DELIVER, ts1);
        assert!(s.upsert_mm(&incoming).unwrap().is_none());
        assert!(!s.has_mm_path(path).unwrap());
        assert!(s.conversations().unwrap().is_empty());

        incoming.state = STATE_RECEIVED;
        let got = s.upsert_mm(&incoming).unwrap().expect("вставка");
        assert_eq!(got.body, "Как дела?");
        assert_eq!(got.peer, demo::PEER_MAMA);
        assert!(!got.read && !got.outgoing);
        assert_eq!(got.status, "received");
        assert_eq!(got.mm_path.as_deref(), Some(path));
        assert_eq!(got.ts_ms, parse_mm_timestamp(ts1).unwrap());
        assert!(s.has_mm_path(path).unwrap());
        assert_eq!(s.messages(demo::PEER_MAMA).unwrap().len(), 1);

        assert!(s.upsert_mm(&incoming).unwrap().is_none());
        assert_eq!(s.messages(demo::PEER_MAMA).unwrap().len(), 1);

        let ts2 = "2026-10-25T09:30:30Z";
        incoming.text = "Как дела? Дописали часть".into();
        incoming.timestamp = ts2.into();
        let updated = s.upsert_mm(&incoming).unwrap().expect("обновление");
        assert_eq!(updated.id, got.id);
        assert_eq!(updated.body, "Как дела? Дописали часть");
        assert_eq!(updated.ts_ms, parse_mm_timestamp(ts2).unwrap());
        assert!(!updated.read);
        let msgs = s.messages("0555 111 222").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].body, "Как дела? Дописали часть");
    }

    #[test]
    fn reused_modem_path_keeps_old_message() {
        // После перезапуска ModemManager путь SMS/0 выдаётся новому сообщению.
        let mut s = Store::open_memory().unwrap();
        let p = "/org/freedesktop/ModemManager1/SMS/0";
        let a = sms(p, demo::PEER_MAMA, "Первое", STATE_RECEIVED, PDU_DELIVER, "2026-10-24T09:30:00Z");
        s.upsert_mm(&a).unwrap().expect("первое");
        let b = sms(p, demo::PEER_MAMA, "Второе", STATE_RECEIVED, PDU_DELIVER, "2026-10-25T09:30:00Z");
        s.upsert_mm(&b).unwrap().expect("второе — новое сообщение");
        let msgs = s.messages(demo::PEER_MAMA).unwrap();
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().any(|m| m.body == "Первое"));
        assert!(msgs.iter().any(|m| m.body == "Второе" && m.mm_path.as_deref() == Some(p)));
        // Тот же текст позже под тем же путём — тоже новое сообщение, не повтор.
        let c = sms(p, demo::PEER_MAMA, "Второе", STATE_RECEIVED, PDU_DELIVER, "2026-10-26T09:30:00Z");
        assert!(s.upsert_mm(&c).unwrap().is_some());
        assert_eq!(s.messages(demo::PEER_MAMA).unwrap().len(), 3);
        // Другой номер под тем же путём.
        let d = sms(p, demo::PEER_OK, "Третье", STATE_RECEIVED, PDU_DELIVER, "2026-10-26T09:30:00Z");
        assert!(s.upsert_mm(&d).unwrap().is_some());
        assert_eq!(s.messages(demo::PEER_OK).unwrap().len(), 1);
        assert_eq!(s.messages(demo::PEER_MAMA).unwrap().len(), 3);
    }

    #[test]
    fn status_report_and_empty_number_skipped() {
        let mut s = Store::open_memory().unwrap();
        let mut report = sms("mm/ok/report", demo::PEER_OK, "Ок", STATE_RECEIVED, PDU_STATUS_REPORT, "");
        report.message_reference = 7;
        report.delivery_state = 0x00;
        assert!(s.upsert_mm(&report).unwrap().is_none());
        assert!(!s.has_mm_path("mm/ok/report").unwrap());
        let empty = sms("mm/mama/1", "()", "Как дела?", STATE_RECEIVED, PDU_DELIVER, "");
        assert!(s.upsert_mm(&empty).unwrap().is_none());
        assert!(!s.has_mm_path("mm/mama/1").unwrap());
        assert!(s.conversations().unwrap().is_empty());
    }

    #[test]
    fn outgoing_some_only_for_new_path() {
        let mut s = Store::open_memory().unwrap();
        let out = sms(
            "mm/mama/out",
            "0555111222",
            "Хорошо, зайду после работы",
            STATE_SENT,
            PDU_SUBMIT,
            "2026-10-25T09:30:00Z",
        );
        let m = s.upsert_mm(&out).unwrap().expect("новый путь");
        assert!(m.outgoing && m.read);
        assert_eq!(m.status, "sent");
        assert_eq!(m.peer, demo::PEER_MAMA);
        assert!(s.upsert_mm(&out).unwrap().is_none());
        assert_eq!(s.messages(demo::PEER_MAMA).unwrap().len(), 1);
    }

    #[test]
    fn mark_read_clears_unread() {
        let mut s = Store::open_memory().unwrap();
        s.seed_demo().unwrap();
        s.mark_read("0555 111 222").unwrap();
        let c = s.conversations().unwrap();
        let mama = c.iter().find(|x| x.peer == demo::PEER_MAMA).unwrap();
        let anya = c.iter().find(|x| x.peer == demo::PEER_ANYA).unwrap();
        let ok = c.iter().find(|x| x.peer == demo::PEER_OK).unwrap();
        assert_eq!(mama.unread, 0);
        assert_eq!(anya.unread, 1);
        assert_eq!(ok.unread, 0);
        assert!(s.messages(demo::PEER_MAMA).unwrap().iter().all(|m| m.read));
    }

    #[test]
    fn duplicate_mm_path_and_empty_peer() {
        let mut s = Store::open_memory().unwrap();
        s.insert(demo::PEER_OK, "Ок", 1, false, true, Some("mm/ok/1"), "received")
            .unwrap();
        let err = s
            .insert(demo::PEER_OK, "Ок", 2, false, true, Some("mm/ok/1"), "received")
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("mm_path"), "{msg}");
        assert_eq!(s.messages(demo::PEER_OK).unwrap().len(), 1);
        let err = s.insert("()", "Ок", 3, false, false, None, "received").unwrap_err();
        assert_eq!(err.to_string(), "пустой номер");
    }

    fn status_of(s: &Store, peer: &str, id: i64) -> String {
        s.messages(peer).unwrap().into_iter().find(|m| m.id == id).unwrap().status
    }

    #[test]
    fn submit_ref_delivered_then_same_report_is_false() {
        let mut s = Store::open_memory().unwrap();
        let m = s.insert("0555 111 222", "ок", 1_000, true, true, None, "sent").unwrap();
        s.note_submit_ref(m.id, "mm/out/1", 7).unwrap();
        let row = s.messages(demo::PEER_MAMA).unwrap();
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].mm_path.as_deref(), Some("mm/out/1"));
        assert!(s.apply_status_report("+996 555 111 222", 7, 0x00).unwrap());
        assert_eq!(status_of(&s, demo::PEER_MAMA, m.id), "delivered");
        assert!(!s.apply_status_report(demo::PEER_MAMA, 7, 0x02).unwrap());
        assert_eq!(status_of(&s, demo::PEER_MAMA, m.id), "delivered");
        assert!(s.note_submit_ref(9_999, "mm/missing", 1).is_err());
    }

    #[test]
    fn permanent_failure_marks_undelivered() {
        let mut s = Store::open_memory().unwrap();
        let m = s.insert(demo::PEER_OK, "нет", 2_000, true, true, Some("mm/out/2"), "sent").unwrap();
        s.note_submit_ref(m.id, "mm/out/2", 9).unwrap();
        assert!(s.apply_status_report(demo::PEER_OK, 9, 0x46).unwrap());
        assert_eq!(status_of(&s, demo::PEER_OK, m.id), "undelivered");
        assert!(!s.apply_status_report(demo::PEER_OK, 9, 0x46).unwrap());
    }

    #[test]
    fn other_reference_and_foreign_tail_do_not_touch() {
        let mut s = Store::open_memory().unwrap();
        let a = s.insert(demo::PEER_MAMA, "a", 1_000, true, true, None, "sent").unwrap();
        let b = s.insert(demo::PEER_MAMA, "b", 2_000, true, true, None, "sent").unwrap();
        let incoming = s.insert(demo::PEER_MAMA, "in", 3_000, false, false, None, "received").unwrap();
        let foreign = s.insert("+7 900 123-45-67", "ru", 4_000, true, true, None, "sent").unwrap();
        s.note_submit_ref(a.id, "mm/a", 7).unwrap();
        s.note_submit_ref(b.id, "mm/b", 8).unwrap();
        s.note_submit_ref(incoming.id, "mm/in", 7).unwrap();
        s.note_submit_ref(foreign.id, "mm/ru", 11).unwrap();

        assert!(s.apply_status_report(demo::PEER_MAMA, 7, 0x00).unwrap());
        assert_eq!(status_of(&s, demo::PEER_MAMA, a.id), "delivered");
        assert_eq!(status_of(&s, demo::PEER_MAMA, b.id), "sent");
        assert_eq!(status_of(&s, demo::PEER_MAMA, incoming.id), "received");
        assert!(!s.apply_status_report(demo::PEER_ANYA, 7, 0x46).unwrap());
        assert_eq!(status_of(&s, demo::PEER_MAMA, a.id), "delivered");

        assert!(!s.apply_status_report("9001234567", 11, 0x00).unwrap());
        assert_eq!(status_of(&s, "+79001234567", foreign.id), "sent");
        assert!(s.apply_status_report("+79001234567", 11, 0x01).unwrap());
        assert_eq!(status_of(&s, "+79001234567", foreign.id), "delivered");

        let waiting = s.insert(demo::PEER_OK, "wait", 5_000, true, true, None, "sent").unwrap();
        s.note_submit_ref(waiting.id, "mm/wait", 4).unwrap();
        assert!(!s.apply_status_report(demo::PEER_OK, 4, 0x21).unwrap());
        assert!(!s.apply_status_report(demo::PEER_OK, 0, 0x00).unwrap());
        assert_eq!(status_of(&s, demo::PEER_OK, waiting.id), "sent");
    }

    #[test]
    fn parts_roundtrip_rejects_empty_name() {
        let mut s = Store::open_memory().unwrap();
        let m = s.insert(demo::PEER_MAMA, "смс", 1, false, false, None, "received").unwrap();
        s.add_parts(m.id, &[]).unwrap();
        assert!(s.parts_for(m.id).unwrap().is_empty());
        s.add_parts(
            m.id,
            &[
                NewPart { mime: "image/jpeg".into(), name: "a.jpg".into(), bytes: 12 },
                NewPart { mime: "text/plain".into(), name: "b.txt".into(), bytes: 3 },
            ],
        )
        .unwrap();
        let parts = s.parts_for(m.id).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].message_id, m.id);
        assert_eq!(parts[0].mime, "image/jpeg");
        assert_eq!(parts[0].name, "a.jpg");
        assert_eq!(parts[0].bytes, 12);
        assert_eq!(parts[1].name, "b.txt");
        assert_eq!(parts[1].bytes, 3);
        assert!(s.parts_for(m.id + 1).unwrap().is_empty());
        let err = s
            .add_parts(m.id, &[NewPart { mime: "image/jpeg".into(), name: String::new(), bytes: 1 }])
            .unwrap_err();
        assert!(err.to_string().contains("имя"), "{err}");
        assert_eq!(s.parts_for(m.id).unwrap().len(), 2);
    }

    #[test]
    fn old_database_gains_msg_ref() {
        let path = std::env::temp_dir().join(format!(
            "n9-sms-msgref-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE messages (
                  id INTEGER PRIMARY KEY,
                  peer TEXT NOT NULL,
                  body TEXT NOT NULL,
                  ts_ms INTEGER NOT NULL,
                  outgoing INTEGER NOT NULL,
                  read INTEGER NOT NULL,
                  mm_path TEXT,
                  status TEXT NOT NULL
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages (peer, body, ts_ms, outgoing, read, status)
                 VALUES ('+996555111222', 'ок', 10, 1, 1, 'sent')",
                rusqlite::params![],
            )
            .unwrap();
        }
        let mut s = Store::open_path(&path).unwrap();
        let id = s.messages("+996555111222").unwrap()[0].id;
        s.note_submit_ref(id, "mm/old", 7).unwrap();
        assert!(s.apply_status_report("0555111222", 7, 0x00).unwrap());
        let row = &s.messages("+996555111222").unwrap()[0];
        assert_eq!(row.status, "delivered");
        assert_eq!(row.mm_path.as_deref(), Some("mm/old"));
        drop(s);
        let label = path.to_string_lossy().to_string();
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{label}-wal"));
        let _ = std::fs::remove_file(format!("{label}-shm"));
    }
}
