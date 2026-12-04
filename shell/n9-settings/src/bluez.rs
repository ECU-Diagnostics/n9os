//! BlueZ через системную шину: один снимок ObjectManager и точечные методы адаптера.
//! Сброс адаптера, FactoryReset и bluetoothctl не вызываются.
//! Агент `org.bluez.Agent1` экспортируется на том же `Connection`, что и клиентские вызовы.
//! Код сопряжения на экран уходит, в лог — нет.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::interface;

const DEST: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const OBJ_MGR: &str = "org.freedesktop.DBus.ObjectManager";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const AGENT_MGR: &str = "org.bluez.AgentManager1";
const AGENT_PATH: &str = "/org/n9/BluetoothAgent";
const NO_BUS: &str = "Нет связи с BlueZ";
const AGENT_WAIT: Duration = Duration::from_secs(60);

type Props = HashMap<String, OwnedValue>;
type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

#[derive(Clone, Debug)]
pub struct BtDevice {
    pub path: String,
    pub address: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    pub rssi: i16,
    pub uuids: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct BtSnapshot {
    pub powered: bool,
    pub discovering: bool,
    pub devices: Vec<BtDevice>,
    pub error: String,
}

impl Default for BtSnapshot {
    fn default() -> Self {
        Self {
            powered: false,
            discovering: false,
            devices: Vec::new(),
            error: String::new(),
        }
    }
}

/// Код подтверждения BlueZ: ровно 6 цифр, ведущие нули сохраняются.
pub fn format_confirm_code(passkey: u32) -> String {
    format!("{:06}", passkey % 1_000_000)
}

/// Уровень сигнала для ряда: «−40 дБм». Минус — U+2212, не дефис, чтобы знак не сливался с обрезкой.
pub(crate) fn format_rssi(rssi: i16) -> String {
    if rssi < 0 {
        format!("\u{2212}{} дБм", rssi.unsigned_abs())
    } else {
        format!("{rssi} дБм")
    }
}

/// Строки bluetoothctl: `Device AA:BB:CC:DD:EE:FF Имя`. Адрес — 17 символов MAC.
pub fn parse_bluetoothctl_devices(text: &str) -> Vec<BtDevice> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("Device ") else { continue };
        if rest.len() < 17 {
            continue;
        }
        let (mac, tail) = rest.split_at(17);
        if !is_mac(mac) {
            continue;
        }
        if let Some(c) = tail.chars().next() {
            if !c.is_whitespace() {
                continue;
            }
        }
        let name = tail.trim();
        let name = if name.is_empty() { mac } else { name };
        out.push(BtDevice {
            path: path_for_mac(mac),
            address: mac.to_string(),
            name: name.to_string(),
            paired: false,
            connected: false,
            rssi: 0,
            uuids: Vec::new(),
        });
    }
    out
}

pub(crate) fn sort_devices(devices: &mut [BtDevice]) {
    devices.sort_by(|a, b| {
        b.paired
            .cmp(&a.paired)
            .then(b.connected.cmp(&a.connected))
            .then(b.rssi.cmp(&a.rssi))
            .then(a.name.cmp(&b.name))
            .then(a.address.cmp(&b.address))
    });
}

/// Путь одного устройства BlueZ (`/org/bluez/hciN/dev_AA_BB_…`), не адаптер и не «/».
pub(crate) fn is_device_path(path: &str) -> bool {
    adapter_of_device(path).is_some()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptKind {
    Confirm,
    Pin,
    Passkey,
    Authorize,
    Service,
    Display,
}

pub(crate) enum UiReply {
    Yes,
    No,
    Text(String),
    Passkey(u32),
    Cancel,
    Timeout,
}

#[derive(Clone)]
pub(crate) struct BtPrompt {
    pub id: u64,
    pub path: String,
    pub kind: PromptKind,
    pub code: String,
    pub service: String,
    pub entered: u16,
}

struct Pending {
    id: u64,
    path: String,
    kind: PromptKind,
    code: String,
    service: String,
    entered: u16,
    reply: Option<Sender<UiReply>>,
}

struct AgentHub {
    pending: Mutex<Option<Pending>>,
    notice: Mutex<Option<String>>,
    next_id: AtomicU64,
    released: AtomicBool,
}

impl AgentHub {
    fn new() -> Self {
        Self {
            pending: Mutex::new(None),
            notice: Mutex::new(None),
            next_id: AtomicU64::new(1),
            released: AtomicBool::new(false),
        }
    }

    fn lock_pending(&self) -> std::sync::MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_notice(&self, text: &str) {
        *self.notice.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.to_string());
    }

    fn snapshot(&self) -> Option<BtPrompt> {
        self.lock_pending().as_ref().map(|p| BtPrompt {
            id: p.id,
            path: p.path.clone(),
            kind: p.kind,
            code: p.code.clone(),
            service: p.service.clone(),
            entered: p.entered,
        })
    }

    fn take_notice(&self) -> Option<String> {
        self.notice.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Ждёт ответ UI на потоке `n9-bt-agent` (`recv_timeout` 60 с).
    /// Сам метод шины только ждёт пробуждения: поток соединения остаётся свободен для Cancel
    /// и клиентских вызовов на том же `Connection`. На UI этот код не выполняется.
    fn ask(self: &Arc<Self>, kind: PromptKind, path: String, code: String, service: String) -> GateWait<UiReply> {
        let (tx, rx) = mpsc::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut slot = self.lock_pending();
            if let Some(old) = slot.take() {
                if let Some(old_tx) = old.reply {
                    let _ = old_tx.send(UiReply::Cancel);
                }
            }
            *slot = Some(Pending {
                id,
                path,
                kind,
                code,
                service,
                entered: 0,
                reply: Some(tx),
            });
        }
        let gate = Arc::new(Gate::new());
        let gate_thread = Arc::clone(&gate);
        let hub = Arc::clone(self);
        let spawned = std::thread::Builder::new().name("n9-bt-agent".into()).spawn(move || {
            let reply = match rx.recv_timeout(AGENT_WAIT) {
                Ok(r) => r,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    hub.expire(id);
                    UiReply::Timeout
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => UiReply::Cancel,
            };
            gate_thread.finish(reply);
        });
        if spawned.is_err() {
            self.expire(id);
            self.set_notice("Не удалось открыть диалог сопряжения");
            gate.finish(UiReply::Cancel);
        }
        GateWait { gate }
    }

    fn show_passive(&self, path: String, code: String, entered: u16) {
        let mut slot = self.lock_pending();
        if let Some(p) = slot.as_mut() {
            if p.reply.is_some() {
                return;
            }
            p.path = path;
            p.kind = PromptKind::Display;
            p.code = code;
            p.entered = entered;
            p.service.clear();
            return;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        *slot = Some(Pending {
            id,
            path,
            kind: PromptKind::Display,
            code,
            service: String::new(),
            entered,
            reply: None,
        });
    }

    fn reply(&self, id: u64, reply: UiReply) -> bool {
        let mut slot = self.lock_pending();
        if slot.as_ref().map(|p| p.id) != Some(id) {
            return false;
        }
        if let Some(p) = slot.take() {
            if let Some(tx) = p.reply {
                let _ = tx.send(reply);
            }
            true
        } else {
            false
        }
    }

    fn cancel(&self) {
        let mut slot = self.lock_pending();
        if let Some(p) = slot.take() {
            self.set_notice("Сопряжение отменено");
            if let Some(tx) = p.reply {
                let _ = tx.send(UiReply::Cancel);
            }
        }
    }

    fn expire(&self, id: u64) {
        let mut slot = self.lock_pending();
        if slot.as_ref().map(|p| p.id) == Some(id) {
            *slot = None;
            self.set_notice("Время ожидания истекло");
        }
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.cancel();
    }
}

struct Gate<T> {
    value: Mutex<Option<T>>,
    waker: Mutex<Option<Waker>>,
}

impl<T> Gate<T> {
    fn new() -> Self {
        Self { value: Mutex::new(None), waker: Mutex::new(None) }
    }

    fn finish(&self, value: T) {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
        if let Some(w) = self.waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            w.wake();
        }
    }
}

struct GateWait<T> {
    gate: Arc<Gate<T>>,
}

impl<T> Future for GateWait<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let gate = &self.get_mut().gate;
        if let Some(v) = gate.value.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Poll::Ready(v);
        }
        *gate.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
        if let Some(v) = gate.value.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Poll::Ready(v);
        }
        Poll::Pending
    }
}

struct BluezAgent {
    hub: Arc<AgentHub>,
}

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

#[interface(name = "org.bluez.Agent1")]
impl BluezAgent {
    fn release(&self) {
        self.hub.release();
    }

    async fn request_pin_code(&self, device: OwnedObjectPath) -> Result<String, AgentError> {
        let reply = self.hub.ask(PromptKind::Pin, device.as_str().to_string(), String::new(), String::new()).await;
        match reply {
            UiReply::Text(pin) => Ok(pin),
            UiReply::Timeout => Err(AgentError::Canceled("Время ожидания истекло".into())),
            UiReply::Cancel => Err(AgentError::Canceled("Сопряжение отменено".into())),
            _ => Err(AgentError::Rejected("Сопряжение отклонено".into())),
        }
    }

    fn display_pin_code(&self, device: OwnedObjectPath, pincode: String) {
        self.hub.show_passive(device.as_str().to_string(), pincode, 0);
    }

    async fn request_passkey(&self, device: OwnedObjectPath) -> Result<u32, AgentError> {
        let reply = self.hub.ask(PromptKind::Passkey, device.as_str().to_string(), String::new(), String::new()).await;
        match reply {
            UiReply::Passkey(n) => Ok(n),
            UiReply::Timeout => Err(AgentError::Canceled("Время ожидания истекло".into())),
            UiReply::Cancel => Err(AgentError::Canceled("Сопряжение отменено".into())),
            _ => Err(AgentError::Rejected("Сопряжение отклонено".into())),
        }
    }

    fn display_passkey(&self, device: OwnedObjectPath, passkey: u32, entered: u16) {
        self.hub.show_passive(device.as_str().to_string(), format_confirm_code(passkey), entered);
    }

    async fn request_confirmation(&self, device: OwnedObjectPath, passkey: u32) -> Result<(), AgentError> {
        let code = format_confirm_code(passkey);
        let reply = self.hub.ask(PromptKind::Confirm, device.as_str().to_string(), code, String::new()).await;
        map_yes(reply)
    }

    async fn request_authorization(&self, device: OwnedObjectPath) -> Result<(), AgentError> {
        let reply = self.hub.ask(PromptKind::Authorize, device.as_str().to_string(), String::new(), String::new()).await;
        map_yes(reply)
    }

    async fn authorize_service(&self, device: OwnedObjectPath, uuid: String) -> Result<(), AgentError> {
        let reply = self.hub.ask(PromptKind::Service, device.as_str().to_string(), String::new(), uuid).await;
        map_yes(reply)
    }

    fn cancel(&self) {
        self.hub.cancel();
    }
}

fn map_yes(reply: UiReply) -> Result<(), AgentError> {
    match reply {
        UiReply::Yes => Ok(()),
        UiReply::Timeout => Err(AgentError::Canceled("Время ожидания истекло".into())),
        UiReply::Cancel => Err(AgentError::Canceled("Сопряжение отменено".into())),
        _ => Err(AgentError::Rejected("Сопряжение отклонено".into())),
    }
}

#[derive(Clone)]
pub struct BtClient {
    conn: Option<Connection>,
    /// Шину не открывали: дамп или демо (`mutations_allowed` == false).
    skipped: bool,
    hub: Arc<AgentHub>,
    registered: Arc<AtomicBool>,
    reg_lock: Arc<Mutex<()>>,
}

impl BtClient {
    pub fn connect() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::offline();
        }
        let hub = Arc::new(AgentHub::new());
        let agent = BluezAgent { hub: Arc::clone(&hub) };
        match Builder::system().and_then(|b| b.serve_at(AGENT_PATH, agent)).and_then(|b| b.build()) {
            Ok(conn) => Self::with_conn(Some(conn), false, hub),
            Err(_) => Self::with_conn(None, false, hub),
        }
    }

    /// Без шины: демо и дамп. snapshot не пишет «Нет связи с BlueZ».
    pub(crate) fn offline() -> Self {
        Self::with_conn(None, true, Arc::new(AgentHub::new()))
    }

    fn with_conn(conn: Option<Connection>, skipped: bool, hub: Arc<AgentHub>) -> Self {
        Self {
            conn,
            skipped,
            hub,
            registered: Arc::new(AtomicBool::new(false)),
            reg_lock: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn agent_prompt(&self) -> Option<BtPrompt> {
        self.hub.snapshot()
    }

    pub(crate) fn agent_reply(&self, id: u64, reply: UiReply) -> bool {
        self.hub.reply(id, reply)
    }

    pub(crate) fn take_agent_notice(&self) -> Option<String> {
        self.hub.take_notice()
    }

    pub fn snapshot(&self) -> BtSnapshot {
        let Some(conn) = self.conn.as_ref() else {
            return BtSnapshot {
                error: if self.skipped { String::new() } else { NO_BUS.to_string() },
                ..BtSnapshot::default()
            };
        };
        let objects = match managed(conn) {
            Ok(o) => o,
            Err(error) => {
                return BtSnapshot { error, ..BtSnapshot::default() };
            }
        };
        let mut snap = BtSnapshot::default();
        if let Some(ap) = adapter_path(&objects) {
            if let Some(props) = iface(&objects, &ap, ADAPTER) {
                snap.powered = prop_bool(props, "Powered");
                snap.discovering = prop_bool(props, "Discovering");
            }
        }
        for (path, ifaces) in &objects {
            let Some(props) = ifaces.get(DEVICE) else { continue };
            let path = path.as_str().to_string();
            let mut address = prop_string(props, "Address");
            if address.is_empty() {
                address = address_from_path(&path);
            }
            let alias = prop_string(props, "Alias");
            let remote = prop_string(props, "Name");
            let name = if !alias.is_empty() {
                alias
            } else if !remote.is_empty() {
                remote
            } else if !address.is_empty() {
                address.clone()
            } else {
                path.clone()
            };
            snap.devices.push(BtDevice {
                path,
                address,
                name,
                paired: prop_bool(props, "Paired"),
                connected: prop_bool(props, "Connected"),
                rssi: prop_rssi(props),
                uuids: prop_strings(props, "UUIDs"),
            });
        }
        sort_devices(&mut snap.devices);
        snap
    }

    pub fn set_powered(&self, on: bool) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        let conn = self.need()?;
        let objects = managed(conn)?;
        let path = adapter_path(&objects).ok_or_else(|| "Адаптер Bluetooth не найден".to_string())?;
        let proxy = Proxy::new(conn, DEST, path.as_str(), PROPS).map_err(|e| e.to_string())?;
        let value = Value::from(on);
        let _: () = proxy.call("Set", &(ADAPTER, "Powered", value)).map_err(human_err)?;
        Ok(())
    }

    pub fn start_discovery(&self) -> Result<(), String> {
        self.adapter_call("StartDiscovery")
    }

    pub fn stop_discovery(&self) -> Result<(), String> {
        self.adapter_call("StopDiscovery")
    }

    /// Pair только после успешной регистрации агента. Ошибка регистрации не ждёт шину.
    pub fn pair(&self, path: &str) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        self.ensure_agent()?;
        self.dev_call(path, "Pair")
    }

    pub fn connect_dev(&self, path: &str) -> Result<(), String> {
        self.dev_call(path, "Connect")
    }

    pub fn disconnect_dev(&self, path: &str) -> Result<(), String> {
        self.dev_call(path, "Disconnect")
    }

    /// Adapter1.RemoveDevice только для этого path. Остальные устройства не трогает.
    pub fn remove(&self, path: &str) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        let adapter = adapter_of_device(path).ok_or_else(|| "Некорректный путь устройства".to_string())?;
        let conn = self.need()?;
        let proxy = Proxy::new(conn, DEST, adapter.as_str(), ADAPTER).map_err(|e| e.to_string())?;
        let op = ObjectPath::try_from(path).map_err(|e| e.to_string())?;
        let _: () = proxy.call("RemoveDevice", &(op,)).map_err(human_err)?;
        Ok(())
    }

    fn ensure_agent(&self) -> Result<(), String> {
        let _guard = self.reg_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.hub.released.swap(false, Ordering::SeqCst) {
            self.registered.store(false, Ordering::SeqCst);
        }
        if self.registered.load(Ordering::SeqCst) {
            return Ok(());
        }
        let conn = self.need()?;
        let proxy = Proxy::new(conn, DEST, "/org/bluez", AGENT_MGR).map_err(|_| NO_BUS.to_string())?;
        let path = ObjectPath::try_from(AGENT_PATH).map_err(|e| e.to_string())?;
        match proxy.call::<_, _, ()>("RegisterAgent", &(path.clone(), "KeyboardDisplay")) {
            Ok(()) => {}
            Err(e) if already_exists(&e) => {}
            Err(e) => return Err(human_err(e)),
        }
        match proxy.call::<_, _, ()>("RequestDefaultAgent", &(path,)) {
            Ok(()) => {}
            Err(e) if already_exists(&e) => {}
            Err(e) => return Err(human_err(e)),
        }
        self.registered.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn need(&self) -> Result<&Connection, String> {
        self.conn.as_ref().ok_or_else(|| NO_BUS.to_string())
    }

    fn adapter_call(&self, method: &str) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        let conn = self.need()?;
        let objects = managed(conn)?;
        let path = adapter_path(&objects).ok_or_else(|| "Адаптер Bluetooth не найден".to_string())?;
        let proxy = Proxy::new(conn, DEST, path.as_str(), ADAPTER).map_err(|e| e.to_string())?;
        let _: () = proxy.call(method, &()).map_err(human_err)?;
        Ok(())
    }

    fn dev_call(&self, path: &str, method: &str) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        if !is_device_path(path) {
            return Err("Некорректный путь устройства".into());
        }
        let conn = self.need()?;
        let proxy = Proxy::new(conn, DEST, path, DEVICE).map_err(|e| e.to_string())?;
        let _: () = proxy.call(method, &()).map_err(human_err)?;
        Ok(())
    }
}

fn managed(conn: &Connection) -> Result<Managed, String> {
    let proxy = Proxy::new(conn, DEST, "/", OBJ_MGR).map_err(|_| NO_BUS.to_string())?;
    proxy.call("GetManagedObjects", &()).map_err(|_| NO_BUS.to_string())
}

fn adapter_path(objects: &Managed) -> Option<String> {
    let mut paths: Vec<String> = objects
        .iter()
        .filter(|(_, ifaces)| ifaces.contains_key(ADAPTER))
        .map(|(p, _)| p.as_str().to_string())
        .collect();
    paths.sort();
    paths.into_iter().next()
}

fn iface<'a>(objects: &'a Managed, path: &str, name: &str) -> Option<&'a Props> {
    objects.iter().find(|(p, _)| p.as_str() == path).and_then(|(_, ifaces)| ifaces.get(name))
}

fn prop_string(props: &Props, key: &str) -> String {
    props.get(key).and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()).unwrap_or_default()
}

fn prop_strings(props: &Props, key: &str) -> Vec<String> {
    props
        .get(key)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<String>::try_from(v).ok())
        .unwrap_or_default()
}

fn prop_bool(props: &Props, key: &str) -> bool {
    props.get(key).and_then(|v| v.try_clone().ok()).and_then(|v| bool::try_from(v).ok()).unwrap_or(false)
}

fn prop_as<T: TryFrom<OwnedValue>>(v: &OwnedValue) -> Option<T> {
    v.try_clone().ok().and_then(|o| T::try_from(o).ok())
}

// BlueZ отдаёт RSSI как int16 (сигнатура `n`); часть снимков — как int32 (`i`).
fn prop_rssi(props: &Props) -> i16 {
    let Some(v) = props.get("RSSI") else { return 0 };
    if let Some(n) = prop_as::<i16>(v) {
        return n;
    }
    if let Some(n) = prop_as::<i32>(v) {
        return n.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    }
    0
}

fn already_exists(e: &zbus::Error) -> bool {
    e.to_string().contains("AlreadyExists")
}

fn human_err(e: zbus::Error) -> String {
    let s = e.to_string();
    if s.contains("Время ожидания истекло") {
        return "Время ожидания истекло".into();
    }
    if s.contains("Сопряжение отменено") {
        return "Сопряжение отменено".into();
    }
    if s.contains("Authentication") || s.contains("Canceled") || s.contains("Cancelled") || s.contains("Rejected") {
        return "Сопряжение отклонено".into();
    }
    if s.contains("AlreadyExists") {
        return "Уже сопряжено".into();
    }
    if s.contains("InProgress") {
        return "Операция уже выполняется".into();
    }
    if s.contains("NotReady") {
        return "Bluetooth не готов".into();
    }
    if s.contains("DoesNotExist") {
        return "Устройство уже удалено".into();
    }
    if s.contains("Failed") || s.contains("NotConnected") {
        return "Не удалось".into();
    }
    if s.contains("ServiceUnknown") || s.contains("NameHasNoOwner") {
        return NO_BUS.into();
    }
    "Ошибка BlueZ".into()
}

fn is_mac(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 17 {
        return false;
    }
    for (i, byte) in b.iter().enumerate() {
        if i % 3 == 2 {
            if *byte != b':' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn path_for_mac(mac: &str) -> String {
    format!("/org/bluez/hci0/dev_{}", mac.replace(':', "_"))
}

fn address_from_path(path: &str) -> String {
    let Some(dev) = path.rsplit('/').next() else { return String::new() };
    let Some(hex) = dev.strip_prefix("dev_") else { return String::new() };
    let parts: Vec<&str> = hex.split('_').collect();
    if parts.len() == 6 && parts.iter().all(|p| p.len() == 2 && is_hex2(p)) {
        parts.join(":")
    } else {
        String::new()
    }
}

fn is_hex2(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `/org/bluez/hci0/dev_AA_BB_CC_DD_EE_10` → `/org/bluez/hci0`.
fn adapter_of_device(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/org/bluez/")?;
    let (hci, dev) = rest.split_once('/')?;
    if !hci.starts_with("hci") || !hci[3..].bytes().all(|b| b.is_ascii_digit()) || hci.len() == 3 {
        return None;
    }
    if !dev.starts_with("dev_") || dev.contains('/') {
        return None;
    }
    Some(format!("/org/bluez/{hci}"))
}

#[cfg(test)]
mod tests {
    use super::{format_confirm_code, format_rssi, parse_bluetoothctl_devices, sort_devices, BtDevice};

    #[test]
    fn parse_two_devices_skip_junk_keep_spaces() {
        let text = "\
Controller AA:BB:CC:DD:EE:00 n9 [default]
Device AA:BB:CC:DD:EE:10 n9-buds
мусор без адреса
Device 11:22:33:44:55:66 Наушники комнаты 2
[CHG] Device AA:BB:CC:DD:EE:10 RSSI: -40
Device ZZ:BB:CC:DD:EE:FF плохо
Device AA:BB:CC:DD:EE:99
";
        let v = parse_bluetoothctl_devices(text);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].address, "AA:BB:CC:DD:EE:10");
        assert_eq!(v[0].address.len(), 17);
        assert_eq!(v[0].name, "n9-buds");
        assert!(!v[0].paired);
        assert!(!v[0].connected);
        assert!(v[0].uuids.is_empty());
        assert_eq!(v[1].address, "11:22:33:44:55:66");
        assert_eq!(v[1].name, "Наушники комнаты 2");
        assert_eq!(v[2].address, "AA:BB:CC:DD:EE:99");
        assert_eq!(v[2].name, "AA:BB:CC:DD:EE:99");
        assert!(parse_bluetoothctl_devices("").is_empty());
        assert!(parse_bluetoothctl_devices("Device AA:BB:CC:DD:EE:10n9-buds\n").is_empty());
    }

    #[test]
    fn rssi_label_is_full_minus_dbm() {
        assert_eq!(format_rssi(-40), "−40 дБм");
        assert_eq!(format_rssi(-40).chars().next(), Some('\u{2212}'));
        assert!(!format_rssi(-40).contains('-'));
        assert_eq!(format_rssi(12), "12 дБм");
    }

    #[test]
    fn confirm_code_is_six_digits() {
        assert_eq!(format_confirm_code(248163), "248163");
        assert_eq!(format_confirm_code(0), "000000");
        assert_eq!(format_confirm_code(42), "000042");
        assert_eq!(format_confirm_code(7), "000007");
        assert_eq!(format_confirm_code(1_000_000), "000000");
        assert_eq!(format_confirm_code(999_999), "999999");
        assert_eq!(format_confirm_code(1_000_042), "000042");
    }

    #[test]
    fn paired_sorted_above_nearby() {
        let mut v = vec![
            sample("рядом", false, false, -20),
            sample("телефон", true, false, -90),
            sample("наушники", true, true, -50),
        ];
        sort_devices(&mut v);
        assert!(v[0].connected && v[0].paired);
        assert!(v[1].paired && !v[1].connected);
        assert!(!v[2].paired);
        assert_eq!(v[0].name, "наушники");
        assert_eq!(v[2].name, "рядом");
    }

    fn sample(name: &str, paired: bool, connected: bool, rssi: i16) -> BtDevice {
        BtDevice {
            path: format!("/org/bluez/hci0/dev_{name}"),
            address: name.into(),
            name: name.into(),
            paired,
            connected,
            rssi,
            uuids: Vec::new(),
        }
    }
}
