//! Клиент `org.freedesktop.ModemManager1.Modem.Messaging` (ModemManager 1.24, system bus).
//!
//! Модем — объект сервиса `org.freedesktop.ModemManager1`, у которого есть интерфейс
//! Messaging. Ищется через ObjectManager.GetManagedObjects на `/org/freedesktop/ModemManager1`.
//! Методы: `List() -> ao`, `Delete(o)`, `Create(a{sv}) -> o` (свойства `number`, `text` и
//! `delivery-report-request` — весь текст сразу, multipart и UCS-2 режет сам MM).
//! Сигнал `Added(o, b)` приходит один раз, на первую часть; следующие части его не шлют.
//! Свойства SMS: State, PduType, Number, Text (UTF-8, UCS-2 уже декодирован), Data
//! (никогда вместе с Text), Timestamp (ISO8601), MessageReference, SMSC, DeliveryState.
//! State: UNKNOWN=0 STORED=1 RECEIVING=2 RECEIVED=3 SENDING=4 SENT=5.
//! PduType: UNKNOWN=0 DELIVER=1 SUBMIT=2 STATUS_REPORT=3.
//! Пока State=RECEIVING, Text может быть неполным — такой снимок только перечитываем
//! (~400 мс, не дольше 60 с). Хранить, уведомлять и удалять можно лишь когда `is_complete()`
//! (STORED/RECEIVED/SENT). `Send()` вызывается на объекте SMS после Create.
//! Сами с модема ничего не удаляем: `delete` зовёт только вызывающий код.

use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::model::{MmSms, STATE_RECEIVED, STATE_RECEIVING, STATE_SENT};
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MsgType;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::MatchRule;

const DEST: &str = "org.freedesktop.ModemManager1";
const ROOT: &str = "/org/freedesktop/ModemManager1";
const IFACE_MSG: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
const IFACE_SMS: &str = "org.freedesktop.ModemManager1.Sms";
const IFACE_PROPS: &str = "org.freedesktop.DBus.Properties";
const IFACE_OM: &str = "org.freedesktop.DBus.ObjectManager";

const REFRESH: Duration = Duration::from_millis(400);
const GIVE_UP: Duration = Duration::from_secs(60);

type Props = HashMap<String, OwnedValue>;
type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

#[derive(Debug)]
pub enum MmError {
    Bus(String),
    NoModem,
    Failed(String),
}

impl std::fmt::Display for MmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MmError::Bus(s) => write!(f, "шина: {s}"),
            MmError::NoModem => f.write_str("модем не найден"),
            MmError::Failed(s) => write!(f, "модем: {s}"),
        }
    }
}

impl std::error::Error for MmError {}

pub trait Messaging {
    fn list(&mut self) -> Result<Vec<crate::model::MmSms>, MmError>;
    fn send_text(&mut self, number: &str, text: &str) -> Result<crate::model::MmSms, MmError>;
    fn delete(&mut self, path: &str) -> Result<(), MmError>;
    /// Неблокирующий опрос уже полученных событий. `wait_ms` игнорируется, если очередь не пуста.
    fn poll(&mut self, wait_ms: u64) -> Result<Vec<crate::model::MmSms>, MmError>;
    fn wake_fd(&self) -> Option<std::os::fd::RawFd>;
    fn clear_wake(&self);
}

pub mod codec {
    /// GSM 03.38 basic (1 септет). ESC (0x1B) — только префикс расширения, не символ текста.
    const BASIC: &str = concat!(
        "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞ",
        "ÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿",
        "abcdefghijklmnopqrstuvwxyzäöñüà",
    );
    /// Расширение (2 септета, после 0x1B): `^{}\[~]|€` и form feed.
    const EXT: &str = "^{}\\[~]|€\u{000c}";

    fn septets(c: char) -> Option<u32> {
        if BASIC.contains(c) {
            Some(1)
        } else if EXT.contains(c) {
            Some(2)
        } else {
            None
        }
    }

    pub fn needs_ucs2(text: &str) -> bool {
        text.chars().any(|c| septets(c).is_none())
    }

    fn utf16_len(text: &str) -> usize {
        text.encode_utf16().count()
    }

    /// Пустая строка — 0. Иначе GSM7 160/153 септета или UCS-2 70/67 кодовых единиц UTF-16.
    pub fn segment_count(text: &str) -> u32 {
        if text.is_empty() {
            return 0;
        }
        if needs_ucs2(text) {
            let n = utf16_len(text);
            if n <= 70 {
                1
            } else {
                ((n + 66) / 67) as u32
            }
        } else {
            let n: u32 = text.chars().map(|c| septets(c).unwrap_or(1)).sum();
            if n <= 160 {
                1
            } else {
                (n + 152) / 153
            }
        }
    }

    pub fn split_segments(text: &str) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        if needs_ucs2(text) {
            split_ucs2(text)
        } else {
            split_gsm(text)
        }
    }

    fn split_ucs2(text: &str) -> Vec<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.len() <= 70 {
            return vec![text.to_string()];
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < units.len() {
            let mut end = (i + 67).min(units.len());
            // Не режем суррогатную пару UTF-16.
            if end < units.len() && (units[end - 1] & 0xFC00) == 0xD800 {
                end -= 1;
            }
            if end == i {
                end = (i + 1).min(units.len());
            }
            match String::from_utf16(&units[i..end]) {
                Ok(s) => out.push(s),
                Err(_) => break,
            }
            i = end;
        }
        out
    }

    fn split_gsm(text: &str) -> Vec<String> {
        let chars: Vec<(char, u32)> = text.chars().map(|c| (c, septets(c).unwrap_or(1))).collect();
        let total: u32 = chars.iter().map(|(_, n)| *n).sum();
        if total <= 160 {
            return vec![text.to_string()];
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let mut used = 0u32;
            let mut j = i;
            while j < chars.len() && used + chars[j].1 <= 153 {
                used += chars[j].1;
                j += 1;
            }
            if j == i {
                j += 1;
            }
            out.push(chars[i..j].iter().map(|(c, _)| *c).collect());
            i = j;
        }
        out
    }

    /// UTF-16BE (UCS-2 для BMP; пары суррогатов сохраняются как есть).
    pub fn encode_ucs2_be(text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.encode_utf16().count() * 2);
        for u in text.encode_utf16() {
            out.push((u >> 8) as u8);
            out.push((u & 0xff) as u8);
        }
        out
    }

    pub fn decode_ucs2_be(data: &[u8]) -> Result<String, ()> {
        if data.len() % 2 != 0 {
            return Err(());
        }
        let mut units = Vec::with_capacity(data.len() / 2);
        for chunk in data.chunks_exact(2) {
            units.push(u16::from_be_bytes([chunk[0], chunk[1]]));
        }
        String::from_utf16(&units).map_err(|_| ())
    }
}

/// Отсекает отчёты о доставке, неполные SMS и повтор того же path+text.
/// Тот же path с другим текстом (склейка частей) отдаётся снова.
#[derive(Default)]
pub struct Ingestor {
    seen: HashMap<String, (String, String)>,
}

impl Ingestor {
    pub fn observe(&mut self, sms: crate::model::MmSms) -> Option<crate::model::MmSms> {
        if sms.is_status_report() || !sms.is_complete() {
            return None;
        }
        // Путь переиспользуется после перезапуска ModemManager — сверяем и время.
        let key = (sms.text.clone(), sms.timestamp.clone());
        if self.seen.get(&sms.path).is_some_and(|prev| prev == &key) {
            return None;
        }
        self.seen.insert(sms.path.clone(), key);
        Some(sms)
    }
}

fn make_eventfd() -> Result<OwnedFd, MmError> {
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if fd < 0 {
        return Err(MmError::Failed(std::io::Error::last_os_error().to_string()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn signal_fd(fd: RawFd) {
    if fd < 0 {
        return;
    }
    let one: u64 = 1;
    unsafe {
        libc::write(fd, &one as *const u64 as *const libc::c_void, 8);
    }
}

fn drain_eventfd(fd: RawFd) {
    if fd < 0 {
        return;
    }
    let mut buf = [0u8; 8];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, 8) };
        if n >= 0 {
            return;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        // EAGAIN: счётчик уже пуст.
        return;
    }
}

pub struct MockModem {
    inbox: Vec<MmSms>,
    queue: VecDeque<MmSms>,
    sent: Vec<MmSms>,
    deleted: Vec<String>,
    next_id: u64,
    wake: Option<OwnedFd>,
}

impl MockModem {
    pub fn new() -> Self {
        MockModem {
            inbox: Vec::new(),
            queue: VecDeque::new(),
            sent: Vec::new(),
            deleted: Vec::new(),
            next_id: 0,
            wake: make_eventfd().ok(),
        }
    }

    pub fn push(&mut self, sms: crate::model::MmSms) {
        if sms.is_complete() {
            self.upsert_inbox(sms.clone());
        }
        self.queue.push_back(sms);
        self.signal();
    }

    /// Два шага `poll`: сначала RECEIVING с `partial`, затем RECEIVED с `full` (тот же path).
    /// В `list` кусок попадает только после доставки полного сообщения через `poll`.
    pub fn push_multipart_script(&mut self, path: &str, number: &str, partial: &str, full: &str) {
        self.queue.push_back(scripted(path, number, partial, STATE_RECEIVING));
        self.queue.push_back(scripted(path, number, full, STATE_RECEIVED));
        self.signal();
    }

    pub fn sent(&self) -> &[crate::model::MmSms] {
        &self.sent
    }

    pub fn deleted(&self) -> &[String] {
        &self.deleted
    }

    fn signal(&self) {
        if let Some(fd) = &self.wake {
            signal_fd(fd.as_raw_fd());
        }
    }

    fn upsert_inbox(&mut self, sms: MmSms) {
        if let Some(slot) = self.inbox.iter_mut().find(|s| s.path == sms.path) {
            *slot = sms;
        } else {
            self.inbox.push(sms);
        }
    }
}

fn scripted(path: &str, number: &str, text: &str, state: u32) -> MmSms {
    MmSms {
        path: path.to_string(),
        number: number.to_string(),
        text: text.to_string(),
        data: Vec::new(),
        state,
        pdu_type: crate::model::PDU_DELIVER,
        timestamp: String::new(),
        message_reference: 0,
        delivery_state: 0,
        smsc: String::new(),
    }
}

impl Messaging for MockModem {
    fn list(&mut self) -> Result<Vec<MmSms>, MmError> {
        Ok(self.inbox.iter().filter(|s| s.is_complete()).cloned().collect())
    }

    fn send_text(&mut self, number: &str, text: &str) -> Result<MmSms, MmError> {
        self.next_id += 1;
        let sms = MmSms {
            path: format!("/org/freedesktop/ModemManager1/SMS/{}", self.next_id),
            number: number.to_string(),
            text: text.to_string(),
            data: Vec::new(),
            state: STATE_SENT,
            pdu_type: crate::model::PDU_SUBMIT,
            timestamp: String::new(),
            message_reference: self.next_id as u32,
            delivery_state: 0,
            smsc: String::new(),
        };
        self.sent.push(sms.clone());
        Ok(sms)
    }

    fn delete(&mut self, path: &str) -> Result<(), MmError> {
        self.deleted.push(path.to_string());
        self.inbox.retain(|s| s.path != path);
        Ok(())
    }

    fn poll(&mut self, _wait_ms: u64) -> Result<Vec<MmSms>, MmError> {
        let Some(sms) = self.queue.pop_front() else {
            return Ok(Vec::new());
        };
        if sms.is_complete() {
            self.upsert_inbox(sms.clone());
        }
        if !self.queue.is_empty() {
            self.signal();
        }
        Ok(vec![sms])
    }

    fn wake_fd(&self) -> Option<RawFd> {
        self.wake.as_ref().map(|fd| fd.as_raw_fd())
    }

    fn clear_wake(&self) {
        if let Some(fd) = &self.wake {
            drain_eventfd(fd.as_raw_fd());
        }
    }
}

fn map_bus(e: zbus::Error) -> MmError {
    let s = e.to_string();
    if s.contains("ServiceUnknown") || s.contains("NameHasNoOwner") {
        MmError::NoModem
    } else if s.contains("ModemManager1.Error")
        || s.contains("org.freedesktop.DBus.Error")
        || s.contains("UnknownObject")
        || s.contains("UnknownMethod")
    {
        MmError::Failed(s)
    } else {
        MmError::Bus(s)
    }
}

fn is_gone(e: &MmError) -> bool {
    matches!(e, MmError::Failed(s) if s.contains("UnknownObject") || s.contains("UnknownMethod") || s.contains("NoSuchObject"))
}

fn prop_u32(props: &Props, key: &str) -> u32 {
    let Some(v) = props.get(key) else { return 0 };
    if let Ok(u) = u32::try_from(v.clone()) {
        return u;
    }
    if let Ok(i) = i32::try_from(v.clone()) {
        return i.max(0) as u32;
    }
    if let Ok(u) = u16::try_from(v.clone()) {
        return u32::from(u);
    }
    0
}

fn prop_string(props: &Props, key: &str) -> String {
    props.get(key).and_then(|v| String::try_from(v.clone()).ok()).unwrap_or_default()
}

fn prop_bytes(props: &Props, key: &str) -> Vec<u8> {
    props.get(key).and_then(|v| Vec::<u8>::try_from(v.clone()).ok()).unwrap_or_default()
}

fn sms_from_props(path: &str, props: &Props) -> MmSms {
    MmSms {
        path: path.to_string(),
        number: prop_string(props, "Number"),
        text: prop_string(props, "Text"),
        data: prop_bytes(props, "Data"),
        state: prop_u32(props, "State"),
        pdu_type: prop_u32(props, "PduType"),
        timestamp: prop_string(props, "Timestamp"),
        message_reference: prop_u32(props, "MessageReference"),
        delivery_state: prop_u32(props, "DeliveryState"),
        smsc: prop_string(props, "SMSC"),
    }
}

fn read_sms(conn: &Connection, path: &str) -> Result<MmSms, MmError> {
    let msg = conn
        .call_method(Some(DEST), path, Some(IFACE_PROPS), "GetAll", &(IFACE_SMS,))
        .map_err(map_bus)?;
    let props: Props = msg.body().deserialize().map_err(|e| MmError::Bus(e.to_string()))?;
    Ok(sms_from_props(path, &props))
}

fn modem_path(conn: &Connection) -> Result<String, MmError> {
    let msg = conn
        .call_method(Some(DEST), ROOT, Some(IFACE_OM), "GetManagedObjects", &())
        .map_err(map_bus)?;
    let objs: Managed = msg.body().deserialize().map_err(|e| MmError::Bus(e.to_string()))?;
    let mut paths: Vec<String> = objs
        .into_iter()
        .filter(|(_, ifaces)| ifaces.contains_key(IFACE_MSG))
        .map(|(path, _)| path.as_str().to_string())
        .collect();
    paths.sort();
    paths.into_iter().next().ok_or(MmError::NoModem)
}

#[derive(PartialEq, Eq)]
struct Snap {
    state: u32,
    pdu: u32,
    number: String,
    text: String,
    data: Vec<u8>,
}

fn emit(tx: &Sender<MmSms>, wake: RawFd, last: &Mutex<HashMap<String, Snap>>, sms: MmSms) -> bool {
    let snap = Snap {
        state: sms.state,
        pdu: sms.pdu_type,
        number: sms.number.clone(),
        text: sms.text.clone(),
        data: sms.data.clone(),
    };
    let mut guard = last.lock().unwrap_or_else(|e| e.into_inner());
    if guard.get(&sms.path) == Some(&snap) {
        return true;
    }
    guard.insert(sms.path.clone(), snap);
    let ok = tx.send(sms).is_ok();
    drop(guard);
    if ok {
        signal_fd(wake);
    }
    ok
}

fn added_rule() -> Option<MatchRule<'static>> {
    let b = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .sender(DEST)
        .ok()?
        .interface(IFACE_MSG)
        .ok()?
        .member("Added")
        .ok()?;
    Some(b.build())
}

fn is_added(msg: &zbus::message::Message) -> bool {
    let h = msg.header();
    h.message_type() == MsgType::Signal
        && h.interface().map(|i| i.as_str()) == Some(IFACE_MSG)
        && h.member().map(|m| m.as_str()) == Some("Added")
}

/// Слушает Added. Каждое новое состояние кладётся в канал; Ingestor снаружи отфильтрует.
fn listen_loop(conn: Connection, tx: Sender<MmSms>, wake: RawFd, pending_tx: Sender<String>, last: Arc<Mutex<HashMap<String, Snap>>>) {
    let Some(rule) = added_rule() else { return };
    let Ok(iter) = MessageIterator::for_match_rule(rule, &conn, Some(64)) else { return };
    for msg in iter {
        let Ok(msg) = msg else { continue };
        if !is_added(&msg) {
            continue;
        }
        let Ok((path, _received)) = msg.body().deserialize::<(OwnedObjectPath, bool)>() else { continue };
        let path = path.as_str().to_string();
        // Added — это новый объект; прежний снимок с этим путём (пути переиспользуются) не в счёт.
        last.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
        match read_sms(&conn, &path) {
            Ok(sms) => {
                let receiving = sms.state == STATE_RECEIVING;
                if !emit(&tx, wake, &last, sms) {
                    return;
                }
                if receiving {
                    let _ = pending_tx.send(path);
                }
            }
            Err(_) => {
                // Объект ещё не готов — дочитываем таймером.
                let _ = pending_tx.send(path);
            }
        }
    }
}

fn refresh_loop(
    conn: Connection,
    tx: Sender<MmSms>,
    wake: RawFd,
    rx: Receiver<String>,
    last: Arc<Mutex<HashMap<String, Snap>>>,
) {
    let mut pending: HashMap<String, Instant> = HashMap::new();
    loop {
        if pending.is_empty() {
            match rx.recv() {
                Ok(path) => {
                    pending.entry(path).or_insert_with(Instant::now);
                }
                Err(_) => return,
            }
            while let Ok(path) = rx.try_recv() {
                pending.entry(path).or_insert_with(Instant::now);
            }
        }
        match rx.recv_timeout(REFRESH) {
            Ok(path) => {
                pending.entry(path).or_insert_with(Instant::now);
                while let Ok(path) = rx.try_recv() {
                    pending.entry(path).or_insert_with(Instant::now);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        pending.retain(|_, since| now.duration_since(*since) < GIVE_UP);
        let paths: Vec<String> = pending.keys().cloned().collect();
        for path in paths {
            match read_sms(&conn, &path) {
                Ok(sms) => {
                    let receiving = sms.state == STATE_RECEIVING;
                    if !emit(&tx, wake, &last, sms) {
                        return;
                    }
                    if !receiving {
                        pending.remove(&path);
                    }
                }
                Err(e) if is_gone(&e) => {
                    pending.remove(&path);
                }
                Err(_) => {}
            }
        }
    }
}

fn spawn_watch(conn: Connection, tx: Sender<MmSms>, wake: RawFd) -> Result<(), MmError> {
    let (pending_tx, pending_rx) = mpsc::channel();
    let last = Arc::new(Mutex::new(HashMap::new()));
    let conn_r = conn.clone();
    let tx_r = tx.clone();
    let last_r = Arc::clone(&last);
    std::thread::Builder::new()
        .name("n9-sms-mm-refresh".into())
        .spawn(move || refresh_loop(conn_r, tx_r, wake, pending_rx, last_r))
        .map_err(|e| MmError::Failed(format!("поток: {e}")))?;
    std::thread::Builder::new()
        .name("n9-sms-mm".into())
        .spawn(move || listen_loop(conn, tx, wake, pending_tx, last))
        .map_err(|e| MmError::Failed(format!("поток: {e}")))?;
    Ok(())
}

pub struct MmClient {
    conn: Connection,
    rx: Receiver<MmSms>,
    wake: OwnedFd,
}

impl MmClient {
    pub fn connect() -> Result<Self, MmError> {
        let conn = Connection::system().map_err(map_bus)?;
        let _modem = modem_path(&conn)?;
        let (tx, rx) = mpsc::channel();
        let wake = make_eventfd()?;
        let fd = wake.as_raw_fd();
        spawn_watch(conn.clone(), tx, fd)?;
        Ok(MmClient { conn, rx, wake })
    }
}

impl Messaging for MmClient {
    fn list(&mut self) -> Result<Vec<MmSms>, MmError> {
        let modem = modem_path(&self.conn)?;
        let msg = self
            .conn
            .call_method(Some(DEST), modem.as_str(), Some(IFACE_MSG), "List", &())
            .map_err(map_bus)?;
        let paths: Vec<OwnedObjectPath> = msg.body().deserialize().map_err(|e| MmError::Bus(e.to_string()))?;
        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            match read_sms(&self.conn, path.as_str()) {
                Ok(sms) => out.push(sms),
                Err(MmError::NoModem) => return Err(MmError::NoModem),
                Err(MmError::Bus(s)) => return Err(MmError::Bus(s)),
                Err(MmError::Failed(_)) => continue,
            }
        }
        Ok(out)
    }

    fn send_text(&mut self, number: &str, text: &str) -> Result<MmSms, MmError> {
        let modem = modem_path(&self.conn)?;
        // Свои String, чтобы оба Value жили одинаково: аргументы функции — разные lifetime.
        let number = number.to_string();
        let text = text.to_string();
        let mut props: HashMap<&str, Value<'_>> = HashMap::new();
        props.insert("number", Value::from(number.as_str()));
        props.insert("text", Value::from(text.as_str()));
        props.insert("delivery-report-request", Value::from(true));
        let msg = self
            .conn
            .call_method(Some(DEST), modem.as_str(), Some(IFACE_MSG), "Create", &(props,))
            .map_err(map_bus)?;
        let path: OwnedObjectPath = msg.body().deserialize().map_err(|e| MmError::Bus(e.to_string()))?;
        self.conn
            .call_method(Some(DEST), path.as_str(), Some(IFACE_SMS), "Send", &())
            .map_err(map_bus)?;
        read_sms(&self.conn, path.as_str())
    }

    fn delete(&mut self, path: &str) -> Result<(), MmError> {
        let modem = modem_path(&self.conn)?;
        let op = ObjectPath::try_from(path).map_err(|e| MmError::Failed(e.to_string()))?;
        self.conn
            .call_method(Some(DEST), modem.as_str(), Some(IFACE_MSG), "Delete", &(op,))
            .map_err(map_bus)?;
        Ok(())
    }

    fn poll(&mut self, wait_ms: u64) -> Result<Vec<MmSms>, MmError> {
        let mut out = Vec::new();
        match self.rx.try_recv() {
            Ok(sms) => out.push(sms),
            Err(TryRecvError::Empty) => {
                if wait_ms == 0 {
                    return Ok(out);
                }
                match self.rx.recv_timeout(Duration::from_millis(wait_ms)) {
                    Ok(sms) => out.push(sms),
                    Err(RecvTimeoutError::Timeout) => return Ok(out),
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(MmError::Bus("канал ModemManager закрыт".into()));
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                return Err(MmError::Bus("канал ModemManager закрыт".into()));
            }
        }
        while let Ok(sms) = self.rx.try_recv() {
            out.push(sms);
        }
        Ok(out)
    }

    fn wake_fd(&self) -> Option<RawFd> {
        Some(self.wake.as_raw_fd())
    }

    fn clear_wake(&self) {
        drain_eventfd(self.wake.as_raw_fd());
    }
}

pub enum AnyModem {
    Live(MmClient),
    Mock(MockModem),
    Offline,
}

impl AnyModem {
    /// `mock` — локальная заглушка. Иначе system bus; если модема нет, `Offline` без паники.
    pub fn open(mock: bool) -> Self {
        if mock {
            AnyModem::Mock(MockModem::new())
        } else {
            match MmClient::connect() {
                Ok(c) => AnyModem::Live(c),
                Err(_) => AnyModem::Offline,
            }
        }
    }

    pub fn is_offline(&self) -> bool {
        matches!(self, AnyModem::Offline)
    }

    pub fn as_messaging(&mut self) -> &mut dyn Messaging {
        self
    }
}

impl Messaging for AnyModem {
    fn list(&mut self) -> Result<Vec<MmSms>, MmError> {
        match self {
            AnyModem::Live(m) => m.list(),
            AnyModem::Mock(m) => m.list(),
            AnyModem::Offline => Ok(Vec::new()),
        }
    }

    fn send_text(&mut self, number: &str, text: &str) -> Result<MmSms, MmError> {
        match self {
            AnyModem::Live(m) => m.send_text(number, text),
            AnyModem::Mock(m) => m.send_text(number, text),
            AnyModem::Offline => Err(MmError::NoModem),
        }
    }

    fn delete(&mut self, path: &str) -> Result<(), MmError> {
        match self {
            AnyModem::Live(m) => m.delete(path),
            AnyModem::Mock(m) => m.delete(path),
            AnyModem::Offline => Err(MmError::NoModem),
        }
    }

    fn poll(&mut self, wait_ms: u64) -> Result<Vec<MmSms>, MmError> {
        match self {
            AnyModem::Live(m) => m.poll(wait_ms),
            AnyModem::Mock(m) => m.poll(wait_ms),
            AnyModem::Offline => Ok(Vec::new()),
        }
    }

    fn wake_fd(&self) -> Option<RawFd> {
        match self {
            AnyModem::Live(m) => m.wake_fd(),
            AnyModem::Mock(m) => m.wake_fd(),
            AnyModem::Offline => None,
        }
    }

    fn clear_wake(&self) {
        match self {
            AnyModem::Live(m) => m.clear_wake(),
            AnyModem::Mock(m) => m.clear_wake(),
            AnyModem::Offline => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PDU_DELIVER, PDU_STATUS_REPORT, PDU_SUBMIT, STATE_SENDING, STATE_STORED, STATE_UNKNOWN};

    fn sample(path: &str, text: &str, state: u32, pdu: u32) -> MmSms {
        MmSms {
            path: path.into(),
            number: "+996500000000".into(),
            text: text.into(),
            data: Vec::new(),
            state,
            pdu_type: pdu,
            timestamp: String::new(),
            message_reference: 0,
            delivery_state: 0,
            smsc: String::new(),
        }
    }

    #[test]
    fn ucs2_detection() {
        assert!(codec::needs_ucs2("Привет"));
        assert!(!codec::needs_ucs2("Hello"));
        assert!(!codec::needs_ucs2("Hello €"));
        assert!(codec::needs_ucs2("Привет €"));
        assert!(!codec::needs_ucs2("^{}\\[~]|€\u{000c}"));
        assert!(!codec::needs_ucs2(""));
    }

    #[test]
    fn ucs2_segment_counts() {
        assert_eq!(codec::segment_count(""), 0);
        assert!(codec::split_segments("").is_empty());
        assert_eq!(codec::segment_count(&"а".repeat(70)), 1);
        assert_eq!(codec::segment_count(&"а".repeat(71)), 2);
        assert_eq!(codec::segment_count(&"а".repeat(134)), 2);
        assert_eq!(codec::segment_count(&"а".repeat(135)), 3);
        assert_eq!(codec::segment_count("Hello"), 1);
        assert_eq!(codec::segment_count(&"A".repeat(160)), 1);
        assert_eq!(codec::segment_count(&"A".repeat(161)), 2);
    }

    #[test]
    fn ucs2_roundtrip() {
        let s = "Привет, мир!";
        let raw = codec::encode_ucs2_be(s);
        assert_eq!(raw.len(), s.encode_utf16().count() * 2);
        assert_eq!(codec::decode_ucs2_be(&raw).unwrap(), s);
        assert!(codec::decode_ucs2_be(&[0x04]).is_err());
    }

    #[test]
    fn split_cyrillic() {
        assert_eq!(codec::split_segments("Привет"), vec!["Привет".to_string()]);
        let long = "я".repeat(135);
        let parts = codec::split_segments(&long);
        assert_eq!(parts.len(), 3);
        assert!(parts[..parts.len() - 1].iter().all(|p| p.chars().count() <= 67));
        assert_eq!(parts[0].chars().count(), 67);
        assert_eq!(parts[1].chars().count(), 67);
        assert_eq!(parts[2].chars().count(), 1);
        assert_eq!(parts.concat(), long);
        let seventy = "ё".repeat(70);
        assert_eq!(codec::split_segments(&seventy), vec![seventy]);
    }

    #[test]
    fn ingestor_waits_for_full_text() {
        let mut g = Ingestor::default();
        assert!(g.observe(sample("/s/1", "част", STATE_RECEIVING, PDU_DELIVER)).is_none());
        let full = g.observe(sample("/s/1", "части целиком", STATE_RECEIVED, PDU_DELIVER)).unwrap();
        assert_eq!(full.text, "части целиком");
        assert!(g.observe(sample("/s/1", "части целиком", STATE_RECEIVED, PDU_DELIVER)).is_none());
        let joined = g.observe(sample("/s/1", "части целиком и хвост", STATE_STORED, PDU_DELIVER)).unwrap();
        assert_eq!(joined.text, "части целиком и хвост");
        assert!(g.observe(sample("/s/2", "доставлено", STATE_RECEIVED, PDU_STATUS_REPORT)).is_none());
        let mut referenced = sample("/s/2b", "доставлено", STATE_RECEIVED, PDU_STATUS_REPORT);
        referenced.message_reference = 7;
        referenced.delivery_state = 0x00;
        assert!(g.observe(referenced).is_none());
        assert!(g.observe(sample("/s/3", "x", STATE_SENDING, PDU_SUBMIT)).is_none());
        assert!(g.observe(sample("/s/3", "x", STATE_UNKNOWN, PDU_SUBMIT)).is_none());
        assert_eq!(g.observe(sample("/s/3", "x", STATE_SENT, PDU_SUBMIT)).unwrap().text, "x");
        // Тот же текст, что был в RECEIVING, после RECEIVED — уже полный снимок.
        assert!(g.observe(sample("/s/4", "ровно", STATE_RECEIVING, PDU_DELIVER)).is_none());
        assert_eq!(g.observe(sample("/s/4", "ровно", STATE_RECEIVED, PDU_DELIVER)).unwrap().text, "ровно");
    }

    #[test]
    fn mock_multipart_then_send_delete() {
        let mut modem = MockModem::new();
        assert!(modem.wake_fd().is_some());
        modem.push_multipart_script("/mm/1", "+996555111222", "При", "Привет");
        assert!(modem.list().unwrap().is_empty());

        let first = modem.poll(0).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].state, STATE_RECEIVING);
        assert_eq!(first[0].text, "При");
        assert_eq!(first[0].path, "/mm/1");
        assert!(modem.list().unwrap().is_empty());

        let second = modem.poll(0).unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].state, STATE_RECEIVED);
        assert_eq!(second[0].text, "Привет");
        assert_eq!(modem.list().unwrap().len(), 1);
        assert!(modem.poll(0).unwrap().is_empty());

        let mut ing = Ingestor::default();
        assert!(ing.observe(first[0].clone()).is_none());
        let kept = ing.observe(second[0].clone()).unwrap();
        assert_eq!(kept.text, "Привет");
        assert!(ing.observe(second[0].clone()).is_none());

        let sent = modem.send_text("+996555111222", "Hello").unwrap();
        assert_eq!(sent.pdu_type, PDU_SUBMIT);
        assert_eq!(sent.state, STATE_SENT);
        assert_eq!(sent.text, "Hello");
        assert_ne!(sent.message_reference, 0);
        assert_eq!(sent.delivery_state, 0);
        assert_eq!(modem.sent().len(), 1);
        assert_eq!(modem.sent()[0].path, sent.path);
        let sent2 = modem.send_text("+996555111222", "ещё").unwrap();
        assert_ne!(sent.path, sent2.path);
        assert_eq!(modem.sent().len(), 2);

        modem.delete("/mm/1").unwrap();
        assert_eq!(modem.deleted(), &["/mm/1".to_string()]);
        assert!(modem.list().unwrap().is_empty());
        modem.clear_wake();
    }

    #[test]
    fn offline_and_mock_open() {
        let mut off = AnyModem::Offline;
        assert!(off.is_offline());
        assert!(off.list().unwrap().is_empty());
        assert!(off.poll(0).unwrap().is_empty());
        assert!(matches!(off.send_text("+1", "a"), Err(MmError::NoModem)));
        assert!(matches!(off.delete("/x"), Err(MmError::NoModem)));
        assert!(off.wake_fd().is_none());
        off.clear_wake();

        let mut live = AnyModem::open(true);
        assert!(!live.is_offline());
        let sms = live.as_messaging().send_text("+996555", "ok").unwrap();
        assert_eq!(sms.state, STATE_SENT);
        match &live {
            AnyModem::Mock(m) => assert_eq!(m.sent().len(), 1),
            _ => panic!("ожидался мок"),
        }
    }

    #[test]
    fn delivery_state_from_props_or_zero() {
        assert_eq!(sms_from_props("/s/0", &Props::new()).delivery_state, 0);
        let mut props = Props::new();
        props.insert("DeliveryState".into(), OwnedValue::try_from(Value::from(0x46u32)).unwrap());
        props.insert("MessageReference".into(), OwnedValue::try_from(Value::from(7u32)).unwrap());
        props.insert("PduType".into(), OwnedValue::try_from(Value::from(PDU_STATUS_REPORT)).unwrap());
        let sms = sms_from_props("/s/1", &props);
        assert_eq!(sms.delivery_state, 0x46);
        assert_eq!(sms.message_reference, 7);
        assert_eq!(sms.pdu_type, PDU_STATUS_REPORT);
    }
}
