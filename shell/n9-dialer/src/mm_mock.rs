//! Мок ModemManager только на переданной частной шине.
//! Голос, Messaging/SMS и USSD. Connection::system() здесь нет: иначе можно занять боевой модем.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, Proxy};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const MM_NAME: &str = "org.freedesktop.ModemManager1";
const MM_ROOT: &str = "/org/freedesktop/ModemManager1";
const MODEM_PATH: &str = "/org/freedesktop/ModemManager1/Modem/0";
const CTL_PATH: &str = "/org/n9/MmMock";
const CTL_IFACE: &str = "org.n9.MmMock";
const IFACE_VOICE: &str = "org.freedesktop.ModemManager1.Modem.Voice";
const IFACE_CALL: &str = "org.freedesktop.ModemManager1.Call";
const IFACE_MSG: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
const IFACE_SMS: &str = "org.freedesktop.ModemManager1.Sms";
#[allow(dead_code)]
const IFACE_USSD: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp.Ussd";
const IFACE_PROPS: &str = "org.freedesktop.DBus.Properties";

const ST_DIALING: i32 = 1;
const ST_RINGING_OUT: i32 = 2;
const ST_RINGING_IN: i32 = 3;
const ST_ACTIVE: i32 = 4;
const ST_HELD: i32 = 5;
const ST_WAITING: i32 = 6;
const ST_TERMINATED: i32 = 7;
const DIR_INCOMING: i32 = 1;
const DIR_OUTGOING: i32 = 2;

// MMSmsState / MMSmsPduType, как в n9-sms.
const SMS_RECEIVED: u32 = 3;
const SMS_SENDING: u32 = 4;
const SMS_SENT: u32 = 5;
const PDU_DELIVER: u32 = 1;
const PDU_SUBMIT: u32 = 2;
// n9-sms считает 0 простоем. После обычного ответа сессия закрыта: не MM idle=1.
const USSD_IDLE: u32 = 0;

struct CallRec {
    number: String,
    state: i32,
    direction: i32,
    dtmf: String,
}

struct SmsRec {
    number: String,
    text: String,
    state: u32,
    pdu_type: u32,
}

struct State {
    next: u32,
    calls: HashMap<String, CallRec>,
    sms_next: u32,
    sms: HashMap<String, SmsRec>,
    ussd_replies: HashMap<String, String>,
    ussd_state: u32,
    /// `Call.Start` отвечает ошибкой (сбой модема после CreateCall).
    fail_start: bool,
}

#[derive(Clone)]
struct Shared {
    inner: Arc<Mutex<State>>,
}

impl Shared {
    fn new() -> Self {
        let mut ussd_replies = HashMap::new();
        ussd_replies.insert("*100#".to_string(), "Баланс: 50 с".to_string());
        Self {
            inner: Arc::new(Mutex::new(State {
                next: 0,
                calls: HashMap::new(),
                sms_next: 0,
                sms: HashMap::new(),
                ussd_replies,
                ussd_state: USSD_IDLE,
                fail_start: false,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn failed(e: impl std::fmt::Display) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(e.to_string())
}

fn missing() -> zbus::fdo::Error {
    zbus::fdo::Error::UnknownObject("нет звонка".into())
}

fn missing_sms() -> zbus::fdo::Error {
    zbus::fdo::Error::UnknownObject("нет SMS".into())
}

async fn emit_state(conn: &zbus::Connection, path: &str, state: i32) -> zbus::fdo::Result<()> {
    let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
    changed.insert("State", Value::from(state));
    let invalidated: Vec<&str> = Vec::new();
    conn.emit_signal(
        None::<&str>,
        path,
        IFACE_PROPS,
        "PropertiesChanged",
        &(IFACE_CALL, changed, invalidated),
    )
    .await
    .map_err(failed)
}

async fn emit_added(
    conn: &zbus::Connection,
    path: &str,
    number: &str,
    state: i32,
    direction: i32,
) -> zbus::fdo::Result<()> {
    let op = ObjectPath::try_from(path).map_err(failed)?;
    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("State", Value::from(state));
    props.insert("Direction", Value::from(direction));
    props.insert("Number", Value::from(number));
    conn.emit_signal(
        None::<&str>,
        MODEM_PATH,
        IFACE_VOICE,
        "CallAdded",
        &(op, props),
    )
    .await
    .map_err(failed)
}

async fn set_state(
    shared: &Shared,
    conn: &zbus::Connection,
    path: &str,
    state: i32,
) -> zbus::fdo::Result<()> {
    {
        let mut g = shared.lock();
        let c = g.calls.get_mut(path).ok_or_else(missing)?;
        c.state = state;
    }
    emit_state(conn, path, state).await
}

async fn publish_call(
    shared: &Shared,
    server: &zbus::ObjectServer,
    conn: &zbus::Connection,
    number: String,
    state: i32,
    direction: i32,
) -> zbus::fdo::Result<OwnedObjectPath> {
    let path = {
        let mut g = shared.lock();
        g.next = g.next.saturating_add(1);
        let path = format!("/org/freedesktop/ModemManager1/Call/{}", g.next);
        g.calls.insert(
            path.clone(),
            CallRec {
                number: number.clone(),
                state,
                direction,
                dtmf: String::new(),
            },
        );
        path
    };
    let registered = server
        .at(
            path.as_str(),
            CallObj {
                shared: shared.clone(),
                path: path.clone(),
            },
        )
        .await
        .map_err(failed)?;
    if !registered {
        shared.lock().calls.remove(&path);
        return Err(failed("звонок уже зарегистрирован"));
    }
    if let Err(e) = emit_added(conn, &path, &number, state, direction).await {
        shared.lock().calls.remove(&path);
        return Err(e);
    }
    OwnedObjectPath::try_from(path).map_err(failed)
}

async fn emit_sms_added(
    conn: &zbus::Connection,
    path: &str,
    received: bool,
) -> zbus::fdo::Result<()> {
    let op = ObjectPath::try_from(path).map_err(failed)?;
    conn.emit_signal(
        None::<&str>,
        MODEM_PATH,
        IFACE_MSG,
        "Added",
        &(op, received),
    )
    .await
    .map_err(failed)
}

async fn set_sms_state(
    shared: &Shared,
    conn: &zbus::Connection,
    path: &str,
    state: u32,
) -> zbus::fdo::Result<()> {
    {
        let mut g = shared.lock();
        let sms = g.sms.get_mut(path).ok_or_else(missing_sms)?;
        sms.state = state;
    }
    let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
    changed.insert("State", Value::from(state));
    let invalidated: Vec<&str> = Vec::new();
    conn.emit_signal(
        None::<&str>,
        path,
        IFACE_PROPS,
        "PropertiesChanged",
        &(IFACE_SMS, changed, invalidated),
    )
    .await
    .map_err(failed)
}

async fn publish_sms(
    shared: &Shared,
    server: &zbus::ObjectServer,
    conn: &zbus::Connection,
    number: String,
    text: String,
    state: u32,
    pdu_type: u32,
    received: bool,
) -> zbus::fdo::Result<OwnedObjectPath> {
    let path = {
        let mut g = shared.lock();
        g.sms_next = g.sms_next.saturating_add(1);
        let path = format!("/org/freedesktop/ModemManager1/SMS/{}", g.sms_next);
        g.sms.insert(
            path.clone(),
            SmsRec {
                number,
                text,
                state,
                pdu_type,
            },
        );
        path
    };
    let registered = server
        .at(
            path.as_str(),
            SmsObj {
                shared: shared.clone(),
                path: path.clone(),
            },
        )
        .await
        .map_err(|e| {
            shared.lock().sms.remove(&path);
            failed(e)
        })?;
    if !registered {
        shared.lock().sms.remove(&path);
        return Err(failed("SMS уже зарегистрировано"));
    }
    if let Err(e) = emit_sms_added(conn, &path, received).await {
        shared.lock().sms.remove(&path);
        let _ = server.remove::<SmsObj, &str>(path.as_str()).await;
        return Err(e);
    }
    OwnedObjectPath::try_from(path).map_err(failed)
}

fn number_of(props: &HashMap<String, OwnedValue>) -> zbus::fdo::Result<String> {
    let v = props
        .get("number")
        .ok_or_else(|| zbus::fdo::Error::InvalidArgs("нет number".into()))?;
    let s: &str = <&str>::try_from(v)
        .map_err(|_| zbus::fdo::Error::InvalidArgs("number не строка".into()))?;
    Ok(s.to_string())
}

fn text_of(props: &HashMap<String, OwnedValue>) -> zbus::fdo::Result<String> {
    let v = props
        .get("text")
        .ok_or_else(|| zbus::fdo::Error::InvalidArgs("нет text".into()))?;
    let s: &str = <&str>::try_from(v)
        .map_err(|_| zbus::fdo::Error::InvalidArgs("text не строка".into()))?;
    Ok(s.to_string())
}

struct VoiceIface {
    shared: Shared,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Voice")]
impl VoiceIface {
    fn list_calls(&self) -> Vec<OwnedObjectPath> {
        let g = self.shared.lock();
        g.calls
            .keys()
            .filter_map(|p| OwnedObjectPath::try_from(p.as_str()).ok())
            .collect()
    }

    async fn create_call(
        &self,
        properties: HashMap<String, OwnedValue>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let number = number_of(&properties)?;
        publish_call(
            &self.shared,
            server,
            conn,
            number,
            ST_DIALING,
            DIR_OUTGOING,
        )
        .await
    }

    async fn delete_call(
        &self,
        call: OwnedObjectPath,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<()> {
        let removed = self.shared.lock().calls.remove(call.as_str());
        if removed.is_none() {
            return Err(missing());
        }
        let _ = server.remove::<CallObj, &str>(call.as_str()).await;
        Ok(())
    }

    /// Как в ModemManager: есть ожидающий входящий - активные на удержание, входящий активен;
    /// иначе активные и удержанные меняются местами (с одним активным это просто удержание).
    async fn hold_and_accept(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let changed = {
            let mut g = self.shared.lock();
            let incoming = g
                .calls
                .iter()
                .find(|(_, c)| c.state == ST_RINGING_IN || c.state == ST_WAITING)
                .map(|(p, _)| p.clone());
            let mut out = Vec::new();
            if let Some(inc) = incoming {
                for (path, call) in g.calls.iter_mut() {
                    if call.state == ST_ACTIVE {
                        call.state = ST_HELD;
                        out.push((path.clone(), ST_HELD));
                    }
                }
                if let Some(call) = g.calls.get_mut(&inc) {
                    call.state = ST_ACTIVE;
                    out.push((inc, ST_ACTIVE));
                }
            } else {
                for (path, call) in g.calls.iter_mut() {
                    let next = match call.state {
                        ST_ACTIVE => ST_HELD,
                        ST_HELD => ST_ACTIVE,
                        _ => continue,
                    };
                    call.state = next;
                    out.push((path.clone(), next));
                }
            }
            out
        };
        for (path, state) in changed {
            emit_state(conn, &path, state).await?;
        }
        Ok(())
    }

    /// Активные сбрасываются, ожидающий (или удержанный) становится активным.
    async fn hangup_and_accept(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let changed = {
            let mut g = self.shared.lock();
            let mut out = Vec::new();
            let mut promote: Option<String> = None;
            let mut held: Option<String> = None;
            for (path, call) in g.calls.iter_mut() {
                match call.state {
                    ST_ACTIVE => {
                        call.state = ST_TERMINATED;
                        out.push((path.clone(), ST_TERMINATED));
                    }
                    ST_WAITING | ST_RINGING_IN => promote = Some(path.clone()),
                    ST_HELD => held = Some(path.clone()),
                    _ => {}
                }
            }
            if let Some(p) = promote.or(held) {
                if let Some(c) = g.calls.get_mut(&p) {
                    c.state = ST_ACTIVE;
                    out.push((p, ST_ACTIVE));
                }
            }
            out
        };
        for (path, state) in changed {
            emit_state(conn, &path, state).await?;
        }
        Ok(())
    }
}

struct MessagingIface {
    shared: Shared,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Messaging")]
impl MessagingIface {
    fn list(&self) -> Vec<OwnedObjectPath> {
        let g = self.shared.lock();
        g.sms
            .keys()
            .filter_map(|p| OwnedObjectPath::try_from(p.as_str()).ok())
            .collect()
    }

    async fn create(
        &self,
        properties: HashMap<String, OwnedValue>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let number = number_of(&properties)?;
        let text = text_of(&properties)?;
        publish_sms(
            &self.shared,
            server,
            conn,
            number,
            text,
            SMS_SENDING,
            PDU_SUBMIT,
            false,
        )
        .await
    }

    async fn delete(
        &self,
        path: OwnedObjectPath,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<()> {
        let p = path.as_str().to_string();
        if !self.shared.lock().sms.contains_key(&p) {
            return Err(missing_sms());
        }
        server
            .remove::<SmsObj, &str>(p.as_str())
            .await
            .map_err(failed)?;
        self.shared.lock().sms.remove(&p);
        Ok(())
    }
}

struct UssdIface {
    shared: Shared,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Modem3gpp.Ussd")]
impl UssdIface {
    #[zbus(property)]
    fn state(&self) -> u32 {
        self.shared.lock().ussd_state
    }

    fn initiate(&self, command: &str) -> zbus::fdo::Result<String> {
        let mut g = self.shared.lock();
        let reply = g
            .ussd_replies
            .get(command)
            .cloned()
            .ok_or_else(|| failed("нет ответа USSD"))?;
        g.ussd_state = USSD_IDLE;
        Ok(reply)
    }

    fn respond(&self, response: &str) -> zbus::fdo::Result<String> {
        let mut g = self.shared.lock();
        let reply = g
            .ussd_replies
            .get(response)
            .cloned()
            .ok_or_else(|| failed("нет сессии USSD"))?;
        g.ussd_state = USSD_IDLE;
        Ok(reply)
    }

    fn cancel(&self) -> zbus::fdo::Result<()> {
        self.shared.lock().ussd_state = USSD_IDLE;
        Ok(())
    }
}

struct CallObj {
    shared: Shared,
    path: String,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Call")]
impl CallObj {
    #[zbus(property)]
    fn state(&self) -> i32 {
        self.shared
            .lock()
            .calls
            .get(&self.path)
            .map(|c| c.state)
            .unwrap_or(0)
    }

    #[zbus(property)]
    fn direction(&self) -> i32 {
        self.shared
            .lock()
            .calls
            .get(&self.path)
            .map(|c| c.direction)
            .unwrap_or(0)
    }

    #[zbus(property)]
    fn number(&self) -> String {
        self.shared
            .lock()
            .calls
            .get(&self.path)
            .map(|c| c.number.clone())
            .unwrap_or_default()
    }

    async fn start(&self, #[zbus(connection)] conn: &zbus::Connection) -> zbus::fdo::Result<()> {
        let dialing = {
            let g = self.shared.lock();
            if g.fail_start {
                return Err(failed("модем отказал в Start"));
            }
            let c = g.calls.get(&self.path).ok_or_else(missing)?;
            c.state == ST_DIALING
        };
        if dialing {
            set_state(&self.shared, conn, &self.path, ST_RINGING_OUT).await?;
        }
        Ok(())
    }

    async fn accept(&self, #[zbus(connection)] conn: &zbus::Connection) -> zbus::fdo::Result<()> {
        let state = {
            let g = self.shared.lock();
            g.calls.get(&self.path).ok_or_else(missing)?.state
        };
        if state == ST_TERMINATED {
            return Err(failed("звонок уже завершён"));
        }
        set_state(&self.shared, conn, &self.path, ST_ACTIVE).await
    }

    async fn hangup(&self, #[zbus(connection)] conn: &zbus::Connection) -> zbus::fdo::Result<()> {
        set_state(&self.shared, conn, &self.path, ST_TERMINATED).await
    }

    fn send_dtmf(&self, tones: &str) -> zbus::fdo::Result<()> {
        let mut g = self.shared.lock();
        let c = g.calls.get_mut(&self.path).ok_or_else(missing)?;
        c.dtmf.push_str(tones);
        Ok(())
    }
}

struct SmsObj {
    shared: Shared,
    path: String,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Sms")]
impl SmsObj {
    #[zbus(property)]
    fn text(&self) -> String {
        self.shared
            .lock()
            .sms
            .get(&self.path)
            .map(|s| s.text.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn number(&self) -> String {
        self.shared
            .lock()
            .sms
            .get(&self.path)
            .map(|s| s.number.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.shared
            .lock()
            .sms
            .get(&self.path)
            .map(|s| s.state)
            .unwrap_or(0)
    }

    #[zbus(property)]
    fn pdu_type(&self) -> u32 {
        self.shared
            .lock()
            .sms
            .get(&self.path)
            .map(|s| s.pdu_type)
            .unwrap_or(0)
    }

    async fn send(&self, #[zbus(connection)] conn: &zbus::Connection) -> zbus::fdo::Result<()> {
        let (state, pdu) = {
            let g = self.shared.lock();
            let sms = g.sms.get(&self.path).ok_or_else(missing_sms)?;
            (sms.state, sms.pdu_type)
        };
        if pdu != PDU_SUBMIT {
            return Err(failed("это не исходящее SMS"));
        }
        if state == SMS_SENT {
            return Ok(());
        }
        if state != SMS_SENDING {
            return Err(failed("SMS не в отправке"));
        }
        set_sms_state(&self.shared, conn, &self.path, SMS_SENT).await
    }
}

struct MockCtl {
    shared: Shared,
}

#[zbus::interface(name = "org.n9.MmMock")]
impl MockCtl {
    async fn incoming(
        &self,
        number: &str,
        #[zbus(object_server)] server: &zbus::ObjectServer,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        publish_call(
            &self.shared,
            server,
            conn,
            number.to_string(),
            ST_RINGING_IN,
            DIR_INCOMING,
        )
        .await
    }

    async fn advance(
        &self,
        path: OwnedObjectPath,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let p = path.as_str().to_string();
        let ok = {
            let g = self.shared.lock();
            let c = g.calls.get(&p).ok_or_else(missing)?;
            c.state == ST_DIALING || c.state == ST_RINGING_OUT
        };
        if !ok {
            return Err(failed("звонок не в наборе"));
        }
        set_state(&self.shared, conn, &p, ST_ACTIVE).await
    }

    async fn set_fail_start(&self, on: bool) -> zbus::fdo::Result<()> {
        self.shared.lock().fail_start = on;
        Ok(())
    }

    /// Звонок исчез между ListCalls и чтением свойств: объект снят, запись в списке осталась.
    async fn vanish(
        &self,
        path: OwnedObjectPath,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<()> {
        server
            .remove::<CallObj, &str>(path.as_str())
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn remote_hangup(
        &self,
        path: OwnedObjectPath,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        set_state(&self.shared, conn, path.as_str(), ST_TERMINATED).await
    }

    fn last_dtmf(&self, path: OwnedObjectPath) -> zbus::fdo::Result<String> {
        let g = self.shared.lock();
        g.calls
            .get(path.as_str())
            .map(|c| c.dtmf.clone())
            .ok_or_else(missing)
    }

    fn set_ussd_reply(&self, command: &str, reply: &str) -> zbus::fdo::Result<()> {
        if command.is_empty() {
            return Err(zbus::fdo::Error::InvalidArgs("пустая команда USSD".into()));
        }
        self.shared
            .lock()
            .ussd_replies
            .insert(command.to_string(), reply.to_string());
        Ok(())
    }

    async fn inject_sms(
        &self,
        number: &str,
        text: &str,
        #[zbus(object_server)] server: &zbus::ObjectServer,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        publish_sms(
            &self.shared,
            server,
            conn,
            number.to_string(),
            text.to_string(),
            SMS_RECEIVED,
            PDU_DELIVER,
            true,
        )
        .await
    }
}

pub struct MockHandle {
    server: Connection,
    client: Connection,
}

impl MockHandle {
    pub fn incoming(&self, number: &str) -> Result<String, String> {
        let path: OwnedObjectPath = self
            .ctl()?
            .call("Incoming", &(number,))
            .map_err(|e| format!("Incoming: {e}"))?;
        Ok(path.as_str().to_string())
    }

    pub fn advance(&self, path: &str) -> Result<(), String> {
        let op = ObjectPath::try_from(path).map_err(|e| format!("путь: {e}"))?;
        self.ctl()?
            .call_method("Advance", &(op,))
            .map_err(|e| format!("Advance: {e}"))?;
        Ok(())
    }

    pub fn remote_hangup(&self, path: &str) -> Result<(), String> {
        let op = ObjectPath::try_from(path).map_err(|e| format!("путь: {e}"))?;
        self.ctl()?
            .call_method("RemoteHangup", &(op,))
            .map_err(|e| format!("RemoteHangup: {e}"))?;
        Ok(())
    }

    pub fn set_fail_start(&self, on: bool) -> Result<(), String> {
        self.ctl()?
            .call_method("SetFailStart", &(on,))
            .map_err(|e| format!("SetFailStart: {e}"))?;
        Ok(())
    }

    pub fn vanish(&self, path: &str) -> Result<(), String> {
        let op = ObjectPath::try_from(path).map_err(|e| format!("путь: {e}"))?;
        self.ctl()?
            .call_method("Vanish", &(op,))
            .map_err(|e| format!("Vanish: {e}"))?;
        Ok(())
    }

    pub fn last_dtmf(&self, path: &str) -> Result<String, String> {
        let op = ObjectPath::try_from(path).map_err(|e| format!("путь: {e}"))?;
        let tones: String = self
            .ctl()?
            .call("LastDtmf", &(op,))
            .map_err(|e| format!("LastDtmf: {e}"))?;
        Ok(tones)
    }

    pub fn set_ussd_reply(&self, command: &str, reply: &str) -> Result<(), String> {
        self.ctl()?
            .call_method("SetUssdReply", &(command, reply))
            .map_err(|e| format!("SetUssdReply: {e}"))?;
        Ok(())
    }

    pub fn inject_sms(&self, number: &str, text: &str) -> Result<String, String> {
        let path: OwnedObjectPath = self
            .ctl()?
            .call("InjectSms", &(number, text))
            .map_err(|e| format!("InjectSms: {e}"))?;
        Ok(path.as_str().to_string())
    }

    pub fn shutdown(self) {
        drop(self);
    }

    fn ctl(&self) -> Result<Proxy<'_>, String> {
        Proxy::new(&self.client, MM_NAME, CTL_PATH, CTL_IFACE).map_err(|e| format!("MmMock: {e}"))
    }
}

impl Drop for MockHandle {
    fn drop(&mut self) {
        let _ = self.server.release_name(MM_NAME);
    }
}

fn must_at(
    server: &zbus::blocking::ObjectServer,
    path: &str,
    iface: impl zbus::object_server::Interface,
    what: &str,
) -> Result<(), String> {
    match server.at(path, iface) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("{what}: интерфейс уже есть")),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

/// Занять org.freedesktop.ModemManager1 ТОЛЬКО на переданной шине.
pub fn spawn(session_addr: &str) -> Result<MockHandle, String> {
    if std::env::var("N9_MM_MOCK_OK").ok().as_deref() != Some("1") {
        return Err("мок запрещён: N9_MM_MOCK_OK не равен 1".into());
    }
    if session_addr.is_empty() || session_addr.contains("system_bus") {
        return Err("мок только на частной шине, не system_bus".into());
    }

    let shared = Shared::new();
    let server = Builder::address(session_addr)
        .map_err(|e| format!("адрес мока: {e}"))?
        .build()
        .map_err(|e| format!("шина мока: {e}"))?;
    {
        let objects = server.object_server();
        must_at(
            &objects,
            MM_ROOT,
            zbus::fdo::ObjectManager,
            "ObjectManager",
        )?;
        must_at(
            &objects,
            MODEM_PATH,
            VoiceIface {
                shared: shared.clone(),
            },
            "Voice",
        )?;
        must_at(
            &objects,
            MODEM_PATH,
            MessagingIface {
                shared: shared.clone(),
            },
            "Messaging",
        )?;
        must_at(
            &objects,
            MODEM_PATH,
            UssdIface {
                shared: shared.clone(),
            },
            "Ussd",
        )?;
        must_at(&objects, CTL_PATH, MockCtl { shared }, "MmMock")?;
    }
    match server.request_name_with_flags(MM_NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        Ok(_) => return Err("имя ModemManager занято".into()),
        Err(e) => return Err(format!("не удалось занять имя: {e}")),
    }

    let client = Builder::address(session_addr)
        .map_err(|e| format!("клиент мока: {e}"))?
        .build()
        .map_err(|e| format!("клиент мока: {e}"))?;
    Ok(MockHandle { server, client })
}
