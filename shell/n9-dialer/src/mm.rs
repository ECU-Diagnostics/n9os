//! Клиент ModemManager. Имя на шине не занимает. Номера в лог не пишет.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use zbus::blocking::connection::Builder as ConnBuilder;
use zbus::blocking::fdo::{ObjectManagerProxy, PropertiesProxy};
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Message;
use zbus::names::InterfaceName;
use zbus::zvariant::{OwnedObjectPath, Value};

use crate::call::{CallSnap, Direction, MmState};

const MM_NAME: &str = "org.freedesktop.ModemManager1";
const MM_ROOT: &str = "/org/freedesktop/ModemManager1";
const IFACE_VOICE: &str = "org.freedesktop.ModemManager1.Modem.Voice";
const IFACE_CALL: &str = "org.freedesktop.ModemManager1.Call";
const IFACE_USSD: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp.Ussd";

pub struct Modem {
    conn: Connection,
    modem_path: String,
    events: Mutex<Receiver<()>>,
    // JoinHandle не Sync; Mutex делает Modem разделяемым между потоками.
    _watch: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Modem {
    /// Закрыть соединение: поток `n9-mm-watch` ждёт сигнал на нём и без этого жил бы вечно
    /// (по потоку на каждое переподключение демона).
    fn drop(&mut self) {
        let _ = self.conn.clone().close();
    }
}

impl Modem {
    /// Система: N9_MM_BUS_ADDRESS=адрес → эта шина;
    /// иначе N9_MM_BUS=session → сессионная;
    /// иначе системная шина. Имя НЕ занимать.
    /// Ошибки — русские строки. Успех только если нашёлся модем с Voice.
    pub fn connect() -> Result<Self, String> {
        if let Ok(addr) = std::env::var("N9_MM_BUS_ADDRESS") {
            if !addr.is_empty() {
                return Self::connect_address(&addr);
            }
        }
        if std::env::var("N9_MM_BUS").ok().as_deref() == Some("session") {
            let conn = Connection::session().map_err(|e| format!("сессионная шина: {e}"))?;
            return Self::from_conn(conn);
        }
        let conn = Connection::system().map_err(|e| format!("системная шина: {e}"))?;
        Self::from_conn(conn)
    }

    pub fn connect_address(addr: &str) -> Result<Self, String> {
        let addr = addr.trim();
        if addr.is_empty() {
            return Err("пустой адрес шины".into());
        }
        let conn = ConnBuilder::address(addr)
            .map_err(|e| format!("адрес шины: {e}"))?
            .build()
            .map_err(|e| format!("подключение к шине: {e}"))?;
        Self::from_conn(conn)
    }

    pub fn list_calls(&self) -> Result<Vec<CallSnap>, String> {
        let voice = self.voice()?;
        let paths: Vec<OwnedObjectPath> = voice
            .call("ListCalls", &())
            .map_err(|e| format!("ListCalls: {e}"))?;
        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            // Звонок мог исчезнуть между ListCalls и чтением свойств (сброс абонентом):
            // это не отказ модема, иначе клиент зря бросит соединение и пересоздаст его.
            if let Some(snap) = self.snap(&path)? {
                out.push(snap);
            }
        }
        Ok(out)
    }

    pub fn create_call(&self, number: &str) -> Result<String, String> {
        let voice = self.voice()?;
        let mut props: HashMap<&str, Value<'_>> = HashMap::new();
        props.insert("number", Value::from(number));
        let path: OwnedObjectPath = voice
            .call("CreateCall", &(props,))
            .map_err(|e| format!("CreateCall: {e}"))?;
        Ok(path.as_str().to_string())
    }

    /// Убрать звонок из ModemManager (`Voice.DeleteCall`).
    pub fn delete_call(&self, path: &str) -> Result<(), String> {
        let voice = self.voice()?;
        let op = zbus::zvariant::ObjectPath::try_from(path).map_err(|e| format!("путь звонка: {e}"))?;
        voice
            .call_method("DeleteCall", &(op,))
            .map_err(|e| format!("DeleteCall: {e}"))?;
        Ok(())
    }

    /// `CreateCall` + `Start`. Если `Start` не прошёл, созданный звонок удаляется:
    /// иначе он висит в ModemManager в состоянии «набор» и мешает следующему вызову.
    pub fn place_call(&self, number: &str) -> Result<String, String> {
        let path = self.create_call(number)?;
        if let Err(e) = self.start(&path) {
            if let Err(d) = self.delete_call(&path) {
                eprintln!("n9-dialer: звонок после сбоя Start не удалён: {d}");
            }
            return Err(e);
        }
        Ok(path)
    }

    pub fn start(&self, path: &str) -> Result<(), String> {
        self.void_at(path, IFACE_CALL, "Start")
    }

    pub fn accept(&self, path: &str) -> Result<(), String> {
        self.void_at(path, IFACE_CALL, "Accept")
    }

    pub fn hangup(&self, path: &str) -> Result<(), String> {
        self.void_at(path, IFACE_CALL, "Hangup")
    }

    pub fn send_dtmf(&self, path: &str, tones: &str) -> Result<(), String> {
        let proxy = self.proxy(path, IFACE_CALL, "SendDtmf")?;
        proxy
            .call_method("SendDtmf", &(tones,))
            .map_err(|e| format!("SendDtmf: {e}"))?;
        Ok(())
    }

    pub fn hold_and_accept(&self) -> Result<(), String> {
        let voice = self.voice()?;
        voice
            .call_method("HoldAndAccept", &())
            .map_err(|e| format!("HoldAndAccept: {e}"))?;
        Ok(())
    }

    /// `Modem3gpp.Ussd.Initiate`. Ответ сети строкой. Голосовой вызов не создаёт.
    pub fn ussd_initiate(&self, command: &str) -> Result<String, String> {
        let proxy = self.proxy(self.modem_path.as_str(), IFACE_USSD, "USSD")?;
        proxy
            .call("Initiate", &(command,))
            .map_err(|e| format!("USSD: {e}"))
    }

    /// `Voice.HangupAndAccept`: сбросить активный и принять ожидающий (или удержанный).
    pub fn hangup_and_accept(&self) -> Result<(), String> {
        let voice = self.voice()?;
        voice
            .call_method("HangupAndAccept", &())
            .map_err(|e| format!("HangupAndAccept: {e}"))?;
        Ok(())
    }

    /// Ждать сигнал CallAdded/CallDeleted/PropertiesChanged до timeout_ms.
    /// false = тишина. Не busy-loop: блокирующее ожидание (поток на итераторе сигналов zbus + mpsc::recv_timeout, либо poll сокета).
    pub fn wait_changed(&self, timeout_ms: u64) -> Result<bool, String> {
        let rx = self
            .events
            .lock()
            .map_err(|_| "очередь сигналов повреждена".to_string())?;
        match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
            Ok(()) => Ok(true),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(false),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err("поток сигналов завершился".into())
            }
        }
    }

    fn from_conn(conn: Connection) -> Result<Self, String> {
        let modem_path = find_voice_modem(&conn)?;
        let (events, watch) = subscribe(conn.clone())?;
        Ok(Self {
            conn,
            modem_path,
            events: Mutex::new(events),
            _watch: Mutex::new(Some(watch)),
        })
    }

    fn voice(&self) -> Result<Proxy<'_>, String> {
        self.proxy(self.modem_path.as_str(), IFACE_VOICE, "Voice")
    }

    fn proxy<'a>(&'a self, path: &'a str, iface: &'a str, what: &str) -> Result<Proxy<'a>, String> {
        Proxy::new(&self.conn, MM_NAME, path, iface).map_err(|e| format!("{what}: {e}"))
    }

    fn void_at(&self, path: &str, iface: &str, method: &str) -> Result<(), String> {
        let proxy = self.proxy(path, iface, method)?;
        proxy
            .call_method(method, &())
            .map_err(|e| format!("{method}: {e}"))?;
        Ok(())
    }

    fn snap(&self, path: &OwnedObjectPath) -> Result<Option<CallSnap>, String> {
        let props = PropertiesProxy::new(&self.conn, MM_NAME, path.as_str())
            .map_err(|e| format!("свойства звонка: {e}"))?;
        let iface = InterfaceName::try_from(IFACE_CALL)
            .map_err(|e| format!("интерфейс Call: {e}"))?;
        let read = || -> Result<(i32, i32, String), String> {
            Ok((
                i32_prop(&props, &iface, "State")?,
                i32_prop(&props, &iface, "Direction")?,
                str_prop(&props, &iface, "Number")?,
            ))
        };
        let (state, direction, number) = match read() {
            Ok(v) => v,
            Err(e) if is_gone(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(Some(CallSnap {
            path: path.as_str().to_string(),
            number,
            state: MmState::from_i32(state),
            direction: Direction::from_i32(direction),
        }))
    }
}

/// Объект звонка уже снят с шины (текст ошибки zbus с именем D-Bus-ошибки).
fn is_gone(e: &str) -> bool {
    e.contains("UnknownObject") || e.contains("Unknown object") || e.contains("UnknownInterface")
}

fn i32_prop(props: &PropertiesProxy<'_>, iface: &InterfaceName<'_>, name: &str) -> Result<i32, String> {
    let v = props
        .get(iface.clone(), name)
        .map_err(|e| format!("{name}: {e}"))?;
    i32::try_from(&v).map_err(|e| format!("{name}: {e}"))
}

fn str_prop(
    props: &PropertiesProxy<'_>,
    iface: &InterfaceName<'_>,
    name: &str,
) -> Result<String, String> {
    let v = props
        .get(iface.clone(), name)
        .map_err(|e| format!("{name}: {e}"))?;
    let s: &str = <&str>::try_from(&v).map_err(|e| format!("{name}: {e}"))?;
    Ok(s.to_string())
}

fn find_voice_modem(conn: &Connection) -> Result<String, String> {
    let om = ObjectManagerProxy::new(conn, MM_NAME, MM_ROOT)
        .map_err(|e| format!("ObjectManager: {e}"))?;
    let objs = om
        .get_managed_objects()
        .map_err(|e| format!("GetManagedObjects: {e}"))?;
    for (path, ifaces) in objs {
        if ifaces.keys().any(|n| n.as_str() == IFACE_VOICE) {
            return Ok(path.as_str().to_string());
        }
    }
    Err("модем с интерфейсом Voice не найден".into())
}

fn subscribe(conn: Connection) -> Result<(Receiver<()>, JoinHandle<()>), String> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(MM_NAME)
        .map_err(|e| format!("правило сигналов: {e}"))?
        .build();
    // Подписка до возврата из connect: сигналы не теряются в окне до потока.
    let iter = MessageIterator::for_match_rule(rule, &conn, Some(64))
        .map_err(|e| format!("подписка на сигналы: {e}"))?;
    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("n9-mm-watch".into())
        .spawn(move || {
            let _conn = conn;
            watch_loop(iter, tx);
        })
        .map_err(|e| format!("поток сигналов: {e}"))?;
    Ok((rx, handle))
}

fn watch_loop(iter: MessageIterator, tx: mpsc::Sender<()>) {
    for msg in iter {
        let Ok(msg) = msg else {
            break;
        };
        if !wakes(&msg) {
            continue;
        }
        if tx.send(()).is_err() {
            break;
        }
    }
}

fn wakes(msg: &Message) -> bool {
    let header = msg.header();
    let Some(member) = header.member() else {
        return false;
    };
    matches!(
        member.as_str(),
        "CallAdded" | "CallDeleted" | "PropertiesChanged"
    )
}
