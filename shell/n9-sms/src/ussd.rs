//! USSD (пример баланса `*100#`) через ModemManager.
//! Интерфейс с armroot: `org.freedesktop.ModemManager1.Modem.Modem3gpp.Ussd`
//! методы `Initiate(s) -> s`, `Respond(s) -> s`, `Cancel()`, свойство `State` (u).
//! Состояния MM: 0 idle, 1 active, 2 user-response.
//! Запасной путь — `org.kde.telephony.UssdUtils`: `initiate`/`respond`/`cancel`
//! ничего не возвращают, текст приходит сигналом `responded` / `notificationReceived`,
//! ошибка — `errorReceived` (аргументы `deviceUni`, текст).
//! Имя на шине не занимаем. Тесты ходят только в `ScriptedUssd` и не открывают шину.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use zbus::blocking::connection::Builder as ConnBuilder;
use zbus::blocking::fdo::{ObjectManagerProxy, PropertiesProxy};
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type as MsgType;
use zbus::names::InterfaceName;
use zbus::zvariant::OwnedValue;
use zbus::MatchRule;

const MM_NAME: &str = "org.freedesktop.ModemManager1";
const MM_ROOT: &str = "/org/freedesktop/ModemManager1";
const IFACE_USSD: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp.Ussd";
const KDE_CANDIDATES: &[&str] = &["org.kde.telephony", "org.kde.telephony.UssdUtils"];
const KDE_PATHS: &[&str] = &["/org/kde/telephony", "/org/kde/telephony/UssdUtils", "/"];
const KDE_IFACE: &str = "org.kde.telephony.UssdUtils";
const KDE_WAIT: Duration = Duration::from_secs(8);

/// Код вида `*100#`, `*#100#`, `#100#`, `*100*1#`. Только цифры, `*` и `#`.
pub fn is_ussd(raw: &str) -> bool {
    let s = raw.trim();
    if s.len() < 3 || !s.ends_with('#') {
        return false;
    }
    let body = &s[..s.len() - 1];
    if !(body.starts_with('*') || body.starts_with('#')) {
        return false;
    }
    !body.is_empty()
        && body
            .chars()
            .all(|c| c.is_ascii_digit() || c == '*' || c == '#')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UssdState {
    Idle,
    Active,
    UserResponse,
}

impl UssdState {
    pub fn from_mm(v: u32) -> Self {
        match v {
            1 => Self::Active,
            2 => Self::UserResponse,
            _ => Self::Idle,
        }
    }

    pub fn needs_reply(self) -> bool {
        matches!(self, Self::Active | Self::UserResponse)
    }
}

pub trait UssdTransport {
    fn initiate(&mut self, command: &str) -> Result<String, String>;
    fn respond(&mut self, text: &str) -> Result<String, String>;
    fn cancel(&mut self) -> Result<(), String>;
    fn state(&mut self) -> Result<UssdState, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exchange {
    pub sent: String,
    pub reply: String,
}

pub struct Session<T> {
    transport: T,
    pub state: UssdState,
    pub last_reply: String,
    pub log: Vec<Exchange>,
}

impl<T: UssdTransport> Session<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            state: UssdState::Idle,
            last_reply: String::new(),
            log: Vec::new(),
        }
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Первая команда — `Initiate` (должен быть USSD-код).
    /// Пока сессия ждёт ответ — `Respond` (цифры или новый код).
    pub fn send(&mut self, text: &str) -> Result<String, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("пустой запрос".into());
        }
        let reply = if self.state.needs_reply() {
            self.transport.respond(text)
        } else if !is_ussd(text) {
            return Err("это не USSD-запрос".into());
        } else {
            self.transport.initiate(text)
        };
        if let Ok(st) = self.transport.state() {
            self.state = st;
        }
        let reply = reply?;
        self.log.push(Exchange {
            sent: text.to_string(),
            reply: reply.clone(),
        });
        self.last_reply = reply.clone();
        Ok(reply)
    }

    pub fn cancel(&mut self) -> Result<(), String> {
        self.transport.cancel()?;
        self.state = UssdState::Idle;
        Ok(())
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        self.state = self.transport.state()?;
        Ok(())
    }
}

/// Модем ModemManager. Шина: `N9_MM_BUS_ADDRESS`, иначе `N9_MM_BUS=session`, иначе системная.
/// `connect` открывает системную шину — из тестов не вызывать.
pub struct MmUssd {
    conn: Connection,
    path: String,
}

impl MmUssd {
    pub fn connect() -> Result<Self, String> {
        if let Ok(addr) = std::env::var("N9_MM_BUS_ADDRESS") {
            if !addr.trim().is_empty() {
                return Self::connect_address(addr.trim());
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
        let conn = ConnBuilder::address(addr)
            .map_err(|e| format!("адрес шины: {e}"))?
            .build()
            .map_err(|e| format!("подключение к шине: {e}"))?;
        Self::from_conn(conn)
    }

    fn from_conn(conn: Connection) -> Result<Self, String> {
        let path = find_modem(&conn)?;
        Ok(Self { conn, path })
    }

    fn proxy(&self) -> Result<Proxy<'_>, String> {
        Proxy::new(&self.conn, MM_NAME, self.path.as_str(), IFACE_USSD)
            .map_err(|e| format!("USSD: {e}"))
    }
}

impl UssdTransport for MmUssd {
    fn initiate(&mut self, command: &str) -> Result<String, String> {
        self.proxy()?
            .call("Initiate", &(command,))
            .map_err(|e| format!("Initiate: {e}"))
    }

    fn respond(&mut self, text: &str) -> Result<String, String> {
        self.proxy()?
            .call("Respond", &(text,))
            .map_err(|e| format!("Respond: {e}"))
    }

    fn cancel(&mut self) -> Result<(), String> {
        self.proxy()?
            .call_method("Cancel", &())
            .map_err(|e| format!("Cancel: {e}"))?;
        Ok(())
    }

    fn state(&mut self) -> Result<UssdState, String> {
        let props = PropertiesProxy::new(&self.conn, MM_NAME, self.path.as_str())
            .map_err(|e| format!("свойства USSD: {e}"))?;
        let iface =
            InterfaceName::try_from(IFACE_USSD).map_err(|e| format!("интерфейс USSD: {e}"))?;
        let v = props
            .get(iface, "State")
            .map_err(|e| format!("State: {e}"))?;
        Ok(UssdState::from_mm(value_u32(&v)?))
    }
}

fn value_u32(v: &OwnedValue) -> Result<u32, String> {
    if let Ok(n) = u32::try_from(v) {
        return Ok(n);
    }
    if let Ok(n) = u16::try_from(v) {
        return Ok(u32::from(n));
    }
    if let Ok(n) = i32::try_from(v) {
        if n >= 0 {
            return Ok(n as u32);
        }
    }
    Err("State: не число".into())
}

fn find_modem(conn: &Connection) -> Result<String, String> {
    let om = ObjectManagerProxy::new(conn, MM_NAME, MM_ROOT)
        .map_err(|e| format!("ObjectManager: {e}"))?;
    let objects = om
        .get_managed_objects()
        .map_err(|e| format!("модемы: {e}"))?;
    for (path, ifaces) in &objects {
        if ifaces.keys().any(|n| n.as_str() == IFACE_USSD) {
            return Ok(path.to_string());
        }
    }
    for (path, ifaces) in &objects {
        let p = path.as_str();
        if p.contains("/Modem/")
            && !p.contains("/SIM/")
            && ifaces.keys().any(|n| n.as_str().ends_with(".Modem"))
        {
            return Ok(path.to_string());
        }
    }
    Err("модем с USSD не найден".into())
}

/// Запасной клиент KDE. Ответ — сигнал, не возвращаемое значение метода.
///
/// Один поток на экземпляр (`MessageIterator::for_match_rule`) кладёт сигналы в канал.
/// Таймаут — это `recv_timeout`, новый поток не стартует.
/// `MessageIterator` в zbus 5 не имеет `next_timeout`, поэтому поток нельзя прервать:
/// после `Drop` он выходит на следующем сигнале (тогда снимается match rule).
/// Если сигнала больше не будет, этот один поток остаётся до конца процесса.
/// На каждый таймаут поток не копится.
pub struct KdeUssd {
    conn: Connection,
    dest: String,
    path: String,
    device_uni: String,
    state_hint: UssdState,
    signals: Option<Receiver<Result<String, String>>>,
}

impl KdeUssd {
    pub fn connect_address(addr: &str, device_uni: &str) -> Result<Self, String> {
        let conn = ConnBuilder::address(addr)
            .map_err(|e| format!("адрес шины: {e}"))?
            .build()
            .map_err(|e| format!("подключение к шине: {e}"))?;
        Self::from_conn(conn, device_uni)
    }

    /// Сессионная шина. Сам запрос в сеть не шлёт — только находит `UssdUtils`.
    pub fn connect_session(device_uni: &str) -> Result<Self, String> {
        let conn = Connection::session().map_err(|e| format!("сессионная шина: {e}"))?;
        Self::from_conn(conn, device_uni)
    }

    fn from_conn(conn: Connection, device_uni: &str) -> Result<Self, String> {
        for dest in KDE_CANDIDATES {
            for path in KDE_PATHS {
                if Proxy::new(&conn, *dest, *path, KDE_IFACE).is_ok() {
                    return Ok(Self {
                        conn,
                        dest: (*dest).to_string(),
                        path: (*path).to_string(),
                        device_uni: device_uni.to_string(),
                        state_hint: UssdState::Idle,
                        signals: None,
                    });
                }
            }
        }
        Err("org.kde.telephony.UssdUtils не найден".into())
    }

    fn proxy(&self) -> Result<Proxy<'_>, String> {
        Proxy::new(
            &self.conn,
            self.dest.as_str(),
            self.path.as_str(),
            KDE_IFACE,
        )
        .map_err(|e| format!("UssdUtils: {e}"))
    }

    /// У KDE нет свойства State. Непустой ответ ставит `UserResponse`
    /// (меню может ждать цифру), пустой ответ и ошибка — `Idle`.
    /// `set_state_hint` держится до следующего ответа.
    pub fn set_state_hint(&mut self, state: UssdState) {
        self.state_hint = state;
    }

    fn prepare_wait(&mut self) -> Result<(), String> {
        let restart = match &self.signals {
            Some(rx) => loop {
                match rx.try_recv() {
                    Ok(_) => continue,
                    Err(TryRecvError::Empty) => break false,
                    Err(TryRecvError::Disconnected) => break true,
                }
            },
            None => true,
        };
        if restart {
            self.signals = Some(spawn_kde_waiter(
                self.conn.clone(),
                &self.dest,
                &self.path,
                self.device_uni.clone(),
            )?);
        }
        Ok(())
    }

    fn recv_reply(&mut self, timeout: Duration) -> Result<String, String> {
        let received = {
            let rx = self.signals.as_ref().ok_or("нет подписки USSD")?;
            rx.recv_timeout(timeout)
        };
        match received {
            Ok(Ok(reply)) => {
                self.state_hint = hint_after_text(&reply);
                Ok(reply)
            }
            Ok(Err(e)) => {
                self.state_hint = UssdState::Idle;
                Err(e)
            }
            Err(RecvTimeoutError::Timeout) => Err("USSD: нет ответа".into()),
            Err(RecvTimeoutError::Disconnected) => {
                self.signals = None;
                Err("USSD: подписка закрыта".into())
            }
        }
    }
}

impl UssdTransport for KdeUssd {
    fn initiate(&mut self, command: &str) -> Result<String, String> {
        self.prepare_wait()?;
        self.proxy()?
            .call_method("initiate", &(self.device_uni.as_str(), command))
            .map_err(|e| format!("initiate: {e}"))?;
        self.recv_reply(KDE_WAIT)
    }

    fn respond(&mut self, text: &str) -> Result<String, String> {
        self.prepare_wait()?;
        self.proxy()?
            .call_method("respond", &(self.device_uni.as_str(), text))
            .map_err(|e| format!("respond: {e}"))?;
        self.recv_reply(KDE_WAIT)
    }

    fn cancel(&mut self) -> Result<(), String> {
        self.proxy()?
            .call_method("cancel", &(self.device_uni.as_str(),))
            .map_err(|e| format!("cancel: {e}"))?;
        self.state_hint = UssdState::Idle;
        Ok(())
    }

    fn state(&mut self) -> Result<UssdState, String> {
        Ok(self.state_hint)
    }
}

fn hint_after_text(reply: &str) -> UssdState {
    if reply.is_empty() {
        UssdState::Idle
    } else {
        UssdState::UserResponse
    }
}

/// `None` — чужой модем или не тот member. Ошибку сети не путаем с текстом ответа.
fn classify_kde(
    member: &str,
    device: &str,
    text: &str,
    want: &str,
) -> Option<Result<String, String>> {
    if device != want {
        return None;
    }
    match member {
        "responded" | "notificationReceived" => Some(Ok(text.to_string())),
        "errorReceived" => Some(Err(if text.is_empty() {
            "USSD: ошибка сети".into()
        } else {
            text.to_string()
        })),
        _ => None,
    }
}

fn spawn_kde_waiter(
    conn: Connection,
    dest: &str,
    path: &str,
    device_uni: String,
) -> Result<Receiver<Result<String, String>>, String> {
    let rule = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .sender(dest)
        .map_err(|e| format!("правило: {e}"))?
        .interface(KDE_IFACE)
        .map_err(|e| format!("правило: {e}"))?
        .path(path)
        .map_err(|e| format!("правило: {e}"))?
        .build();
    let iter = MessageIterator::for_match_rule(rule, &conn, Some(64))
        .map_err(|e| format!("подписка USSD: {e}"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("n9-ussd-kde".into())
        .spawn(move || {
            let _conn = conn;
            for msg in iter {
                let Ok(msg) = msg else { break };
                let member = msg.header().member().map(|m| m.as_str().to_string());
                let Ok((dev, text)) = msg.body().deserialize::<(String, String)>() else {
                    continue;
                };
                let Some(parsed) =
                    classify_kde(member.as_deref().unwrap_or(""), &dev, &text, &device_uni)
                else {
                    continue;
                };
                if tx.send(parsed).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| format!("поток USSD: {e}"))?;
    Ok(rx)
}

/// Транспорт для тестов. Скрипт: код → ответ. `follow` — состояние после Initiate.
pub struct ScriptedUssd {
    pub replies: Vec<(String, String)>,
    pub follow: UssdState,
    pub state: UssdState,
    pub cancelled: bool,
    pub calls: Vec<String>,
}

impl ScriptedUssd {
    pub fn new(replies: Vec<(String, String)>) -> Self {
        Self {
            replies,
            follow: UssdState::Idle,
            state: UssdState::Idle,
            cancelled: false,
            calls: Vec::new(),
        }
    }
}

impl UssdTransport for ScriptedUssd {
    fn initiate(&mut self, command: &str) -> Result<String, String> {
        self.calls.push(format!("I:{command}"));
        let reply = self
            .replies
            .iter()
            .find(|(c, _)| c == command)
            .map(|(_, r)| r.clone())
            .unwrap_or_else(|| "OK".into());
        self.state = self.follow;
        Ok(reply)
    }

    fn respond(&mut self, text: &str) -> Result<String, String> {
        self.calls.push(format!("R:{text}"));
        self.state = UssdState::Idle;
        Ok(format!("ответ:{text}"))
    }

    fn cancel(&mut self) -> Result<(), String> {
        self.cancelled = true;
        self.state = UssdState::Idle;
        Ok(())
    }

    fn state(&mut self) -> Result<UssdState, String> {
        Ok(self.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_balance_codes() {
        assert!(is_ussd("*100#"));
        assert!(is_ussd(" *100*1# "));
        assert!(is_ussd("*#06#"));
        assert!(is_ussd("#100#"));
        assert!(!is_ussd("100"));
        assert!(!is_ussd("*100"));
        assert!(!is_ussd("+996555010203"));
        assert!(!is_ussd(""));
        assert!(is_ussd(" *100# "));
        assert!(!is_ussd("*100#x"));
        assert!(!is_ussd("*10 0#"));
        assert!(!is_ussd("баланс"));
    }

    #[test]
    fn session_initiate_then_respond_then_cancel() {
        let mut s = Session::new(ScriptedUssd::new(vec![(
            "*100#".into(),
            "Баланс: 50 с".into(),
        )]));
        s.transport_mut().follow = UssdState::UserResponse;
        let reply = s.send("*100#").unwrap();
        assert_eq!(reply, "Баланс: 50 с");
        assert_eq!(s.state, UssdState::UserResponse);
        let reply = s.send("1").unwrap();
        assert_eq!(reply, "ответ:1");
        assert_eq!(s.state, UssdState::Idle);
        s.transport_mut().follow = UssdState::Active;
        s.send("*100#").unwrap();
        s.cancel().unwrap();
        assert!(s.transport_mut().cancelled);
        assert_eq!(s.state, UssdState::Idle);
        assert!(s.send("привет").is_err());
    }

    #[test]
    fn mm_state_codes() {
        assert_eq!(UssdState::from_mm(0), UssdState::Idle);
        assert_eq!(UssdState::from_mm(1), UssdState::Active);
        assert_eq!(UssdState::from_mm(2), UssdState::UserResponse);
        assert_eq!(UssdState::from_mm(9), UssdState::Idle);
    }

    #[test]
    fn kde_signal_classified_without_bus() {
        let dev = "/org/freedesktop/ModemManager1/Modem/0";
        assert_eq!(
            classify_kde("responded", dev, "Баланс: 50 с", dev)
                .unwrap()
                .unwrap(),
            "Баланс: 50 с"
        );
        assert_eq!(
            classify_kde("notificationReceived", dev, "меню", dev)
                .unwrap()
                .unwrap(),
            "меню"
        );
        assert!(classify_kde("errorReceived", dev, "сбой", dev)
            .unwrap()
            .is_err());
        assert!(classify_kde("responded", "/Modem/1", "x", dev).is_none());
        assert!(classify_kde("initiated", dev, "*100#", dev).is_none());
        assert_eq!(hint_after_text("Баланс: 50 с"), UssdState::UserResponse);
        assert_eq!(hint_after_text(""), UssdState::Idle);
    }
}
