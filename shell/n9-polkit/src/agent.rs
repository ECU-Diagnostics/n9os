// polkit-агент на системной шине: регистрация в Authority и приём
// BeginAuthentication / CancelAuthentication. Сами запросы обрабатывает helper.rs (поток на каждый запрос).
use crate::helper::{self, Job};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

pub const AGENT_PATH: &str = "/org/n9/PolicyKitAgent";
pub const AUTHORITY_DEST: &str = "org.freedesktop.PolicyKit1";
pub const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
pub const AUTHORITY_IF: &str = "org.freedesktop.PolicyKit1.Authority";
const LOGIND_DEST: &str = "org.freedesktop.login1";

/// Команды от UI к потоку помощника.
pub enum Cmd {
    Respond(String),
    Cancel,
}

/// Событие от агентских потоков к главному (Wayland) потоку.
pub enum Ev {
    Begin(Begin),
    Cancel(String),
    Prompt { cookie: String, text: String },
    Info { cookie: String, text: String },
    Error { cookie: String, text: String },
    Done { cookie: String },
}

pub struct Begin {
    pub cookie: String,
    pub action: String,
    pub message: String,
    pub cmd: Sender<Cmd>,
    pub pid: Arc<AtomicI32>,
    /// Взводится при отмене (кнопка «Отмена», закрытие окна, CancelAuthentication).
    pub cancelled: Arc<AtomicBool>,
}

/// Отправка события в главный поток с пробуждением его poll() через self-pipe.
#[derive(Clone)]
pub struct Notifier {
    pub tx: Sender<Ev>,
    pub wake: Arc<Mutex<UnixStream>>,
}

impl Notifier {
    pub fn send(&self, ev: Ev) {
        if self.tx.send(ev).is_ok() {
            if let Ok(mut w) = self.wake.lock() {
                let _ = w.write(&[1]);
            }
        }
    }
}

/// Прерывание запроса: убить помощника и сообщить потоку об отмене.
pub fn abort(pid: &AtomicI32, cmd: &Sender<Cmd>, cancelled: &AtomicBool) {
    cancelled.store(true, Ordering::SeqCst);
    let p = pid.load(Ordering::SeqCst);
    if p > 0 {
        unsafe {
            libc::kill(p, libc::SIGTERM);
        }
    }
    let _ = cmd.send(Cmd::Cancel);
}

/// Ошибки D-Bus агента. `Cancelled` -> `org.freedesktop.PolicyKit1.Error.Cancelled`:
/// именно так polkit узнаёт, что пользователь отменил диалог (иначе Authority ждёт таймаут).
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
pub enum PkError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Cancelled(String),
}

/// Итог запроса -> ответ метода BeginAuthentication.
pub fn outcome(cancelled: bool) -> Result<(), PkError> {
    if cancelled {
        Err(PkError::Cancelled("Authentication was cancelled".into()))
    } else {
        Ok(())
    }
}

pub struct AgentIface {
    pub notifier: Notifier,
    pub conn: Connection,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl AgentIface {
    async fn begin_authentication(
        &self,
        action_id: &str,
        message: &str,
        _icon_name: &str,
        _details: HashMap<String, OwnedValue>,
        cookie: &str,
        identities: Vec<(String, HashMap<String, OwnedValue>)>,
    ) -> Result<(), PkError> {
        let uid = identities
            .iter()
            .filter(|(kind, _)| kind == "unix-user")
            .find_map(|(_, d)| d.get("uid").and_then(|v| u32::try_from(v.clone()).ok()));
        let Some(uid) = uid else {
            eprintln!("n9-polkit: запрос {action_id} без unix-user, отклонён");
            self.notifier.send(Ev::Done { cookie: cookie.to_string() });
            return Ok(());
        };
        let (cmd_tx, cmd_rx) = channel();
        let pid = Arc::new(AtomicI32::new(0));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (reply_tx, reply_rx) = async_channel::bounded::<bool>(1);
        self.notifier.send(Ev::Begin(Begin {
            cookie: cookie.to_string(),
            action: action_id.to_string(),
            message: message.to_string(),
            cmd: cmd_tx,
            pid: pid.clone(),
            cancelled: cancelled.clone(),
        }));
        let job = Job {
            cookie: cookie.to_string(),
            uid,
            cmd: cmd_rx,
            pid,
            cancelled,
            reply: reply_tx,
            notifier: self.notifier.clone(),
            conn: self.conn.clone(),
        };
        std::thread::spawn(move || helper::run(job));
        // метод возвращается только по завершении запроса (как требует polkit); отмена -> ошибка Cancelled
        let was_cancelled = reply_rx.recv().await.unwrap_or(true);
        outcome(was_cancelled)
    }

    /// CancelAuthentication: окно закрывается (Ev::Cancel -> abort), поток помощника завершается,
    /// а ожидающий BeginAuthentication получает Cancelled.
    fn cancel_authentication(&self, cookie: &str) {
        self.notifier.send(Ev::Cancel(cookie.to_string()));
    }
}

/// Идентификатор сессии: XDG_SESSION_ID, иначе первая активная локальная сессия пользователя в logind
/// (user-службы не лежат в scope сессии, поэтому переменная может отсутствовать).
pub fn session_id(conn: &Connection) -> Option<String> {
    // polkit сверяет session-id с сессией вызывающего так же, как logind:
    // своя сессия по PID, а у службы systemd --user (сессии нет) — Display пользователя.
    // XDG_SESSION_ID от greetd тут не годится: он может отличаться от Display.
    let uid = unsafe { libc::getuid() };
    let mgr = Proxy::new(conn, LOGIND_DEST, "/org/freedesktop/login1", "org.freedesktop.login1.Manager").ok()?;
    if let Ok(sp) = mgr.call::<_, _, OwnedObjectPath>("GetSessionByPID", &(std::process::id(),)) {
        if let Ok(s) = Proxy::new(conn, LOGIND_DEST, sp.as_str().to_owned(), "org.freedesktop.login1.Session") {
            if let Ok(id) = s.get_property::<String>("Id") {
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
    }
    // Display-сессия пользователя (greetd: рядом может жить greeter-сессия)
    if let Ok(up) = mgr.call::<_, _, OwnedObjectPath>("GetUser", &(uid,)) {
        if let Ok(u) = Proxy::new(conn, LOGIND_DEST, up.as_str().to_owned(), "org.freedesktop.login1.User") {
            if let Ok((id, path)) = u.get_property::<(String, OwnedObjectPath)>("Display") {
                if !id.is_empty() && path.as_str() != "/" {
                    return Some(id);
                }
            }
        }
    }
    if let Ok(v) = std::env::var("XDG_SESSION_ID") {
        if !v.is_empty() {
            return Some(v);
        }
    }
    let sessions: Vec<(String, u32, String, String, OwnedObjectPath)> = mgr.call("ListSessions", &()).ok()?;
    for (id, u, _, _, path) in sessions {
        if u != uid {
            continue;
        }
        let Ok(sp) = Proxy::new(conn, LOGIND_DEST, path.as_str(), "org.freedesktop.login1.Session") else {
            continue;
        };
        let active: bool = sp.get_property("Active").unwrap_or(false);
        let remote: bool = sp.get_property("Remote").unwrap_or(true);
        if active && !remote {
            return Some(id);
        }
    }
    None
}

/// Регистрация агента: subject = unix-session текущей сессии.
pub fn register(conn: &Connection, session: &str) -> zbus::Result<()> {
    let proxy = Proxy::new(conn, AUTHORITY_DEST, AUTHORITY_PATH, AUTHORITY_IF)?;
    let mut details: HashMap<&str, Value> = HashMap::new();
    details.insert("session-id", Value::from(session));
    let subject = ("unix-session", details);
    let locale = std::env::var("LANG").unwrap_or_else(|_| "C".to_string());
    let path = AGENT_PATH;
    proxy.call_method("RegisterAuthenticationAgent", &(subject, locale.as_str(), path))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::DBusError;

    #[test]
    fn cancelled_maps_to_polkit_error_name() {
        let e = outcome(true).unwrap_err();
        assert_eq!(e.name().as_str(), "org.freedesktop.PolicyKit1.Error.Cancelled");
        assert!(outcome(false).is_ok());
    }

    #[test]
    fn abort_marks_cancelled_and_stops_helper() {
        let (tx, rx) = channel();
        let pid = AtomicI32::new(0);
        let cancelled = AtomicBool::new(false);
        abort(&pid, &tx, &cancelled);
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(matches!(rx.recv().unwrap(), Cmd::Cancel));
    }

    /// Кнопка «Отмена» -> abort() -> ожидающий BeginAuthentication получает Cancelled.
    #[test]
    fn pending_begin_gets_cancelled_after_abort() {
        let (tx, _rx) = channel();
        let pid = AtomicI32::new(0);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (rtx, rrx) = async_channel::bounded::<bool>(1);
        abort(&pid, &tx, &cancelled);
        // помощник завершился и сообщает итог
        rtx.send_blocking(cancelled.load(Ordering::SeqCst)).unwrap();
        let got = rrx.recv_blocking().unwrap();
        let err = outcome(got).unwrap_err();
        assert_eq!(err.name().as_str(), "org.freedesktop.PolicyKit1.Error.Cancelled");
    }
}
