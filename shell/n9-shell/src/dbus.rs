// D-Bus (zbus 5, блокирующий API, отдельные потоки): сервер org.n9.Shell1, подписки на сигналы
// org.n9.Power1.VolumeChanged / org.n9.Notifications1.{Changed,Popup}, вызовы n9-notifyd и n9-powerd.
use crate::ui::Notif;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MsgType;
use zbus::MatchRule;

pub enum Ev {
    OpenShade,
    Home,
    /// Super: домой. Меню приложений больше нет, старые вызовы композитора приходят сюда.
    Super,
    Osd(String, f32),
    Volume(f32, bool),
    NotifChanged,
    /// Всплывашка разрешена (нет DND, экран не заблокирован): список и само уведомление.
    Popup(Notif),
    Notifs(Vec<Notif>),
    /// true — открыть задачи, false — закрыть.
    Recents(bool),
    /// Кнопка «Задачи»: открыть или закрыть (см. Shell::toggle_recents).
    ToggleRecents,
    /// Закрыть верхний слой. Композитор уже получил `true` из `Back()`.
    CloseLayer(crate::ui::desk_types::Layer),
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

struct Shell1 {
    tx: Mutex<Sender<Ev>>,
    wake: Wake,
    nav: Arc<Mutex<crate::ui::desk_types::NavSnap>>,
}

impl Shell1 {
    fn send(&self, e: Ev) {
        let _ = self.tx.lock().unwrap().send(e);
        (self.wake)();
    }
    /// Super: на блокировке молчит, иначе домой.
    fn super_home(&self) {
        if !self.nav.lock().unwrap().locked {
            self.send(Ev::Super);
        }
    }
}

#[zbus::interface(name = "org.n9.Shell1")]
impl Shell1 {
    fn open_shade(&self) {
        self.send(Ev::OpenShade);
    }
    fn home(&self) {
        self.send(Ev::Home);
    }
    /// Совместимость с композитором: Super раньше открывал меню приложений, теперь это «домой».
    /// Метод оставлен, пока n9-comp его зовёт. На блокировке молчит.
    fn toggle_drawer(&self) {
        self.super_home();
    }
    /// То же для Super после сворачивания окон.
    fn open_drawer(&self) {
        self.super_home();
    }
    fn show_osd(&self, kind: String, value: f64) {
        self.send(Ev::Osd(kind, value as f32));
    }

    /// Задачи. Повтор при уже открытых закрывает их. На блокировке молчит.
    fn recents(&self) {
        let snap = *self.nav.lock().unwrap();
        match crate::ui::nav::recents(&snap) {
            // Свой слой закрыт: задачи композитора могут быть открыты — решает toggle_recents.
            crate::ui::nav::RecentsCmd::Open => self.send(Ev::ToggleRecents),
            crate::ui::nav::RecentsCmd::Close => self.send(Ev::Recents(false)),
            crate::ui::nav::RecentsCmd::Ignore => {}
        }
    }

    /// Закрыть верхний слой оболочки. false — слоя нет, композитор шлёт Escape сам.
    fn back(&self) -> bool {
        let snap = *self.nav.lock().unwrap();
        match crate::ui::nav::back(&snap) {
            Some(layer) => {
                self.send(Ev::CloseLayer(layer));
                true
            }
            None => false,
        }
    }
}

#[derive(Clone)]
pub struct Bus {
    conn: Connection,
    tx: Arc<Mutex<Sender<Ev>>>,
    wake: Wake,
    pub nav: Arc<Mutex<crate::ui::desk_types::NavSnap>>,
}

pub fn start(tx: Sender<Ev>, wake: Wake) -> Option<Bus> {
    let nav = Arc::new(Mutex::new(crate::ui::desk_types::NavSnap { locked: false, shade: 0.0, recents: 0.0 }));
    let conn = zbus::blocking::connection::Builder::session()
        .ok()?
        .name("org.n9.Shell1")
        .ok()?
        .serve_at(
            "/org/n9/Shell",
            Shell1 { tx: Mutex::new(tx.clone()), wake: wake.clone(), nav: nav.clone() },
        )
        .ok()?
        .build()
        .ok()?;
    for (iface, tag) in [("org.n9.Power1", 0), ("org.n9.Notifications1", 1)] {
        let Ok(b) = MatchRule::builder().msg_type(MsgType::Signal).interface(iface) else { continue };
        let rule = b.build();
        let Ok(it) = MessageIterator::for_match_rule(rule, &conn, Some(16)) else { continue };
        let (tx, wake) = (tx.clone(), wake.clone());
        let pconn = conn.clone();
        std::thread::spawn(move || {
            for m in it.flatten() {
                let hdr = m.header();
                let Some(member) = hdr.member().map(|m| m.as_str().to_string()) else { continue };
                let ev = match (tag, member.as_str()) {
                    (0, "VolumeChanged") => m.body().deserialize::<(f64, bool)>().ok().map(|(v, mu)| Ev::Volume(v as f32, mu)),
                    (1, "Changed") => Some(Ev::NotifChanged),
                    (1, "Popup") => {
                        if let Ok(id) = m.body().deserialize::<u32>() {
                            // DND/блокировка и выборка — в отдельном потоке, чтобы не задерживать сигналы
                            let (c, tx, wake) = (pconn.clone(), tx.clone(), wake.clone());
                            std::thread::spawn(move || {
                                if let Some((list, n)) = fetch_popup(&c, id) {
                                    let _ = tx.send(Ev::Notifs(list));
                                    let _ = tx.send(Ev::Popup(n));
                                    wake();
                                }
                            });
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(ev) = ev {
                    let _ = tx.send(ev);
                    wake();
                }
            }
        });
    }
    Some(Bus { conn, tx: Arc::new(Mutex::new(tx)), wake, nav })
}

type Row = (u32, String, String, String, String, Vec<String>, i64);

fn rows_to_notifs(rows: Vec<Row>) -> Vec<Notif> {
    rows.into_iter().map(|r| Notif { id: r.0, app: r.1, icon: r.2, summary: r.3, body: r.4, ts_ms: r.6 }).collect()
}

fn bool_prop(c: &Connection, dest: &str, path: &str, iface: &str, name: &str) -> Option<bool> {
    let m = c.call_method(Some(dest), path, Some("org.freedesktop.DBus.Properties"), "Get", &(iface, name)).ok()?;
    let v: zbus::zvariant::OwnedValue = m.body().deserialize().ok()?;
    bool::try_from(v).ok()
}

/// logind LockedHint сессии (его выставляет n9-lock). Нет ответа — считаем «не заблокировано».
fn is_locked() -> bool {
    let Ok(sys) = Connection::system() else { return false };
    bool_prop(&sys, "org.freedesktop.login1", "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session", "LockedHint").unwrap_or(false)
}

/// Для сигнала Popup(id): None при DoNotDisturb или на экране блокировки (или если уведомления уже нет).
fn fetch_popup(c: &Connection, id: u32) -> Option<(Vec<Notif>, Notif)> {
    let dest = "org.n9.Notifications1";
    let m = c.call_method(Some(dest), "/org/n9/Notifications", Some(dest), "List", &()).ok()?;
    let list = rows_to_notifs(m.body().deserialize::<Vec<Row>>().ok()?);
    let n = list.iter().find(|n| n.id == id)?.clone();
    if bool_prop(c, dest, "/org/n9/Notifications", dest, "DoNotDisturb").unwrap_or(false) || is_locked() {
        return None;
    }
    Some((list, n))
}

impl Bus {
    fn spawn_call(&self, dest: &'static str, path: &'static str, method: &'static str, id: Option<u32>) {
        let c = self.conn.clone();
        std::thread::spawn(move || {
            let _ = match id {
                Some(i) => c.call_method(Some(dest), path, Some(dest), method, &(i,)),
                None => c.call_method(Some(dest), path, Some(dest), method, &()),
            };
        });
    }

    /// Обновить список уведомлений (результат придёт как Ev::Notifs).
    pub fn refresh_notifs(&self) {
        let (c, tx, wake) = (self.conn.clone(), self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let r = c.call_method(Some("org.n9.Notifications1"), "/org/n9/Notifications", Some("org.n9.Notifications1"), "List", &());
            if let Ok(m) = r {
                if let Ok(rows) = m.body().deserialize::<Vec<Row>>() {
                    let v = rows_to_notifs(rows);
                    let _ = tx.lock().unwrap().send(Ev::Notifs(v));
                    wake();
                }
            }
        });
    }
    pub fn dismiss(&self, id: u32) {
        self.spawn_call("org.n9.Notifications1", "/org/n9/Notifications", "Dismiss", Some(id));
    }
    pub fn invoke(&self, id: u32, action: String) {
        let c = self.conn.clone();
        std::thread::spawn(move || {
            let d = "org.n9.Notifications1";
            let _ = c.call_method(Some(d), "/org/n9/Notifications", Some(d), "Invoke", &(id, action.as_str()));
        });
    }
    pub fn dismiss_all(&self) {
        self.spawn_call("org.n9.Notifications1", "/org/n9/Notifications", "DismissAll", None);
    }
    /// Питание: org.n9.Power1.<method>, при ошибке — systemctl <fallback>.
    pub fn power(&self, method: &'static str, fallback: &'static str) {
        let c = self.conn.clone();
        std::thread::spawn(move || {
            let r = c.call_method(Some("org.n9.Power1"), "/org/n9/Power", Some("org.n9.Power1"), method, &());
            if r.is_err() {
                crate::sys::spawn("systemctl", &[fallback]);
            }
        });
    }
    pub fn set_brightness(&self, v: f32) {
        let c = self.conn.clone();
        std::thread::spawn(move || {
            let r = c.call_method(Some("org.n9.Power1"), "/org/n9/Power", Some("org.n9.Power1"), "SetBrightness", &(v as f64));
            if r.is_err() {
                crate::sys::set_bright(v);
            }
        });
    }
}
