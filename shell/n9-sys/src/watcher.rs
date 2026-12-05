//! Поток-наблюдатель: подписывается на сигналы D-Bus и шлёт обновлённый `Status` в mpsc‑канал,
//! будя eventfd (для poll‑цикла UI). Таймеров‑опросов нет: поток спит в чтении сокета шины.
use crate::dbusutil::{Props, Result};
use crate::eventfd::EventFd;
use crate::nm::NmReader;
use crate::status::Status;
use crate::{audio, bluez, mm, sysfs, upower};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::blocking::{fdo::DBusProxy, Connection, MessageIterator};
use zbus::message::Type;
use zbus::{MatchRule, Message};

/// Куда подключаться. `Default` — реальные шины (system + session из окружения).
pub struct Config {
    pub system: Option<Connection>,
    pub session: Option<Connection>,
    /// Слушать `pactl subscribe` (громкость из PipeWire). В тестах выключают.
    pub audio_events: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config { system: crate::dbusutil::system().ok(), session: crate::dbusutil::session().ok(), audio_events: true }
    }
}

struct Shared {
    status: Mutex<Status>,
    tx: Mutex<Sender<Status>>,
    efd: EventFd,
}

impl Shared {
    fn update(&self, f: impl FnOnce(&mut Status)) {
        let mut g = self.status.lock().unwrap();
        let before = g.clone();
        f(&mut g);
        if *g != before {
            let _ = self.tx.lock().unwrap().send(g.clone());
            self.efd.signal();
        }
    }
}

pub struct Watcher {
    sh: Arc<Shared>,
    rx: Receiver<Status>,
    system: Option<Connection>,
    session: Option<Connection>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sub {
    Nm,
    Bt,
    Mm,
    Up,
}

const WATCHED: [(&str, Sub); 4] = [
    (crate::nm::DEST, Sub::Nm),
    (crate::bluez::DEST, Sub::Bt),
    (crate::mm::DEST, Sub::Mm),
    (crate::upower::DEST, Sub::Up),
];

impl Watcher {
    /// Первичное чтение выполняется синхронно (до возврата), затем стартуют потоки событий.
    pub fn start(cfg: Config) -> Result<Watcher> {
        let (tx, rx) = channel();
        let efd = EventFd::new().map_err(|e| zbus::Error::Failure(e.to_string()))?;
        let sh = Arc::new(Shared { status: Mutex::new(Status::default()), tx: Mutex::new(tx), efd });
        let mut nm = NmReader::new();
        // Сначала подписка, потом первичное чтение: события между ними не теряются.
        let sys_it = cfg.system.as_ref().map(subscribe_system);
        let ses_it = cfg.session.as_ref().map(subscribe_session);
        {
            let mut s = Status::default();
            if let Some(c) = &cfg.system {
                s.net = nm.read(c);
                s.bt = bluez::read(c);
                s.modem = mm::read(c);
            }
            s.battery = upower::read(cfg.system.as_ref());
            s.hw = sysfs::hw();
            s.audio = if cfg.audio_events { audio::read().unwrap_or_default() } else { Default::default() };
            *sh.status.lock().unwrap() = s;
        }
        if let (Some(c), Some(it)) = (cfg.system.clone(), sys_it) {
            let sh2 = sh.clone();
            std::thread::Builder::new().name("n9-sys-system".into()).spawn(move || run_system(c, it, sh2, nm)).ok();
        }
        if let (Some(c), Some(it)) = (cfg.session.clone(), ses_it) {
            let sh2 = sh.clone();
            std::thread::Builder::new().name("n9-sys-session".into()).spawn(move || run_session(c, it, sh2)).ok();
        }
        if cfg.audio_events {
            let sh2 = sh.clone();
            audio::listen(move || {
                if let Some(a) = audio::read() {
                    sh2.update(|s| s.audio = a);
                }
            });
        }
        Ok(Watcher { sh, rx, system: cfg.system, session: cfg.session })
    }

    /// Дескриптор для poll/epoll: читаем, когда есть новые данные.
    pub fn fd(&self) -> RawFd {
        self.sh.efd.as_raw_fd()
    }

    /// Сбросить eventfd и вернуть последнее состояние, если были обновления.
    pub fn drain(&self) -> Option<Status> {
        self.sh.efd.clear();
        let mut last = None;
        while let Ok(s) = self.rx.try_recv() {
            last = Some(s);
        }
        last
    }

    /// Блокирующее ожидание обновления (для CLI/тестов).
    pub fn recv_timeout(&self, d: Duration) -> Option<Status> {
        match self.rx.recv_timeout(d) {
            Ok(s) => {
                self.sh.efd.clear();
                Some(s)
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    pub fn snapshot(&self) -> Status {
        self.sh.status.lock().unwrap().clone()
    }

    pub fn system_bus(&self) -> Option<&Connection> {
        self.system.as_ref()
    }
    pub fn session_bus(&self) -> Option<&Connection> {
        self.session.as_ref()
    }

    /// Прочитать подсветку/фонарик из sysfs (после собственной записи; sysfs событий не даёт).
    pub fn refresh_hw(&self) {
        let h = sysfs::hw();
        self.sh.update(|s| s.hw = h);
    }
    /// Перечитать громкость (после своей записи).
    pub fn refresh_audio(&self) {
        if let Some(a) = audio::read() {
            self.sh.update(|s| s.audio = a);
        }
    }
}

fn add_rules(conn: &Connection, rules: Vec<MatchRule<'static>>) {
    if let Ok(p) = DBusProxy::new(conn) {
        for r in rules {
            let _ = p.add_match_rule(r);
        }
    }
}

fn sender_rule(name: &'static str) -> Option<MatchRule<'static>> {
    Some(MatchRule::builder().msg_type(Type::Signal).sender(name).ok()?.build())
}

/// Имена изменённых свойств сообщения PropertiesChanged.
fn changed_keys(msg: &Message) -> Vec<String> {
    match msg.body().deserialize::<(String, Props, Vec<String>)>() {
        Ok((_, mut m, inv)) => {
            let mut k: Vec<String> = m.drain().map(|x| x.0).collect();
            k.extend(inv);
            k
        }
        Err(_) => vec![],
    }
}

fn any_in(keys: &[String], wl: &[&str]) -> bool {
    keys.iter().any(|k| wl.contains(&k.as_str()))
}

fn classify(msg: &Message, active_ap: Option<&str>) -> Option<Sub> {
    let h = msg.header();
    if h.message_type() != Type::Signal {
        return None;
    }
    let path = h.path().map(|p| p.as_str()).unwrap_or("");
    let iface = h.interface().map(|i| i.as_str()).unwrap_or("");
    let member = h.member().map(|m| m.as_str()).unwrap_or("");
    if iface == "org.freedesktop.DBus" && member == "NameOwnerChanged" {
        let (name, _, _) = msg.body().deserialize::<(String, String, String)>().ok()?;
        return WATCHED.iter().find(|(n, _)| *n == name).map(|x| x.1);
    }
    let props = member == "PropertiesChanged";
    if path.starts_with("/org/freedesktop/NetworkManager") {
        if path.contains("/Settings") {
            return None;
        }
        if props && path.contains("/AccessPoint/") && Some(path) != active_ap {
            return None; // сила чужих точек меняется постоянно — нам неважна
        }
        return Some(Sub::Nm);
    }
    if path.starts_with("/org/bluez") || (path == "/" && iface == "org.freedesktop.DBus.ObjectManager") {
        if props {
            let k = changed_keys(msg);
            return any_in(&k, &["Powered", "Discovering", "Connected", "Alias", "Name", "Paired"]).then_some(Sub::Bt);
        }
        return Some(Sub::Bt); // InterfacesAdded/Removed
    }
    if path.starts_with("/org/freedesktop/ModemManager1") {
        if props {
            let k = changed_keys(msg);
            return any_in(&k, &["State", "SignalQuality", "AccessTechnologies", "OperatorName", "RegistrationState", "Sim"])
                .then_some(Sub::Mm);
        }
        return matches!(member, "InterfacesAdded" | "InterfacesRemoved").then_some(Sub::Mm);
    }
    if path.starts_with("/org/freedesktop/UPower/devices/") {
        if props {
            let k = changed_keys(msg);
            return any_in(&k, &["Percentage", "State", "TimeToEmpty", "TimeToFull", "IsPresent"]).then_some(Sub::Up);
        }
    }
    None
}

fn subscribe_system(conn: &Connection) -> MessageIterator {
    let mut rules: Vec<MatchRule<'static>> = WATCHED.iter().filter_map(|(n, _)| sender_rule(n)).collect();
    if let Ok(r) = MatchRule::builder().msg_type(Type::Signal).sender("org.freedesktop.DBus").and_then(|b| b.member("NameOwnerChanged")) {
        rules.push(r.build());
    }
    add_rules(conn, rules);
    MessageIterator::from(conn.clone())
}

fn run_system(conn: Connection, it: MessageIterator, sh: Arc<Shared>, mut nm: NmReader) {
    for msg in it {
        let Ok(msg) = msg else { continue };
        let Some(sub) = classify(&msg, nm.active_ap.as_deref()) else { continue };
        match sub {
            Sub::Nm => {
                let n = nm.read(&conn);
                sh.update(|s| s.net = n);
            }
            Sub::Bt => {
                let b = bluez::read(&conn);
                sh.update(|s| s.bt = b);
            }
            Sub::Mm => {
                let m = mm::read(&conn);
                sh.update(|s| s.modem = m);
            }
            Sub::Up => {
                let b = upower::read(Some(&conn));
                sh.update(|s| s.battery = b);
            }
        }
    }
}

/// Сессионная шина: n9-powerd шлёт VolumeChanged и меняет Brightness.
fn subscribe_session(conn: &Connection) -> MessageIterator {
    if let Ok(b) = MatchRule::builder().msg_type(Type::Signal).path("/org/n9/Power") {
        add_rules(conn, vec![b.build()]);
    }
    MessageIterator::from(conn.clone())
}

fn run_session(_conn: Connection, it: MessageIterator, sh: Arc<Shared>) {
    for msg in it {
        let Ok(msg) = msg else { continue };
        let h = msg.header();
        if h.message_type() != Type::Signal || h.path().map(|p| p.as_str()) != Some("/org/n9/Power") {
            continue;
        }
        match h.member().map(|m| m.as_str()) {
            Some("VolumeChanged") => {
                if let Ok((v, m)) = msg.body().deserialize::<(f64, bool)>() {
                    sh.update(|s| s.audio = crate::status::AudioStatus { volume: v as f32, muted: m });
                }
            }
            Some("PropertiesChanged") => {
                if let Ok((_, props, _)) = msg.body().deserialize::<(String, Props, Vec<String>)>() {
                    if let Some(b) = props.get("Brightness").and_then(|v| f64::try_from(v.try_clone().ok()?).ok()) {
                        sh.update(|s| s.hw.brightness = b as f32);
                    }
                }
            }
            _ => {}
        }
    }
}
