//! Интеграционные тесты на частной сессионной шине (dbus-daemon --session).
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

type Row = (u32, String, String, String, String, Vec<String>, i64);

struct Env {
    bus: Child,
    addr: String,
    daemon: Option<Child>,
    dir: std::path::PathBuf,
}
impl Drop for Env {
    fn drop(&mut self) {
        if let Some(d) = &mut self.daemon {
            let _ = d.kill();
            let _ = d.wait();
        }
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup(name: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("n9-notifyd-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut bus = Command::new("dbus-daemon")
        .args(["--session", "--print-address", "--nofork"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon");
    let mut addr = String::new();
    BufReader::new(bus.stdout.take().unwrap()).read_line(&mut addr).unwrap();
    let mut e = Env { bus, addr: addr.trim().to_string(), daemon: None, dir };
    // Звук по умолчанию включён; в тестах глушим, чтобы не звать pw-play.
    start_daemon(&mut e, &["--no-sound"]);
    e
}

fn start_daemon(e: &mut Env, extra: &[&str]) {
    if let Some(mut d) = e.daemon.take() {
        let _ = d.kill();
        let _ = d.wait();
    }
    e.daemon = Some(
        Command::new(env!("CARGO_BIN_EXE_n9-notifyd"))
            .args(extra)
            .env("DBUS_SESSION_BUS_ADDRESS", &e.addr)
            .env("XDG_STATE_HOME", e.dir.join("state"))
            .env("XDG_CACHE_HOME", e.dir.join("cache"))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let c = client(e);
    for _ in 0..100 {
        let ok = c
            .call_method(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications", Some("org.freedesktop.Notifications"), "GetServerInformation", &())
            .is_ok();
        if ok {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("демон не поднялся");
}

fn client(e: &Env) -> Connection {
    zbus::blocking::connection::Builder::address(e.addr.as_str()).unwrap().build().unwrap()
}

fn fdo(c: &Connection) -> Proxy<'static> {
    Proxy::new(c, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications").unwrap()
}
fn n9(c: &Connection) -> Proxy<'static> {
    Proxy::new(c, "org.n9.Notifications1", "/org/n9/Notifications", "org.n9.Notifications1").unwrap()
}

fn notify(c: &Connection, app: &str, replaces: u32, summary: &str, body: &str, actions: Vec<&str>, hints: HashMap<&str, Value>, timeout: i32) -> u32 {
    fdo(c).call("Notify", &(app, replaces, "", summary, body, actions, hints, timeout)).unwrap()
}

fn list(c: &Connection) -> Vec<Row> {
    n9(c).call("List", &()).unwrap()
}

fn wait_sig<T: Send + 'static>(mk: impl FnOnce() -> Box<dyn Iterator<Item = T> + Send> + Send + 'static) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let (rdy_tx, rdy_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut it = mk();
        let _ = rdy_tx.send(());
        if let Some(v) = it.next() {
            let _ = tx.send(v);
        }
    });
    rdy_rx.recv().unwrap();
    std::thread::sleep(Duration::from_millis(100)); // подписка на шине
    rx
}

fn sig_iter(e: &Env, iface: &'static str, path: &'static str, name: &'static str) -> mpsc::Receiver<zbus::Message> {
    let addr = e.addr.clone();
    wait_sig(move || {
        let c = zbus::blocking::connection::Builder::address(addr.as_str()).unwrap().build().unwrap();
        let p = Proxy::new(&c, "org.freedesktop.DBus", path, iface).unwrap();
        // подписка по правилу без отправителя
        let rule = format!("type='signal',interface='{iface}',member='{name}'");
        c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "AddMatch", &(rule,)).unwrap();
        drop(p);
        Box::new(zbus::blocking::MessageIterator::from(c).filter_map(move |m| {
            let m = m.ok()?;
            (m.header().member().map(|x| x.as_str()) == Some(name)).then_some(m)
        }))
    })
}

#[test]
fn server_info_caps() {
    let e = setup("info");
    let c = client(&e);
    let (n, _v, _ver, spec): (String, String, String, String) = fdo(&c).call("GetServerInformation", &()).unwrap();
    assert_eq!(n, "n9-notifyd");
    assert_eq!(spec, "1.2");
    let caps: Vec<String> = fdo(&c).call("GetCapabilities", &()).unwrap();
    for k in ["body", "body-markup", "actions", "persistence", "icon-static", "sound", "x-n9-groups", "x-n9-vibrate"] {
        assert!(caps.iter().any(|x| x == k), "{k}");
    }
}

#[test]
fn notify_replace_markup_group() {
    let e = setup("repl");
    let c = client(&e);
    let a = notify(&c, "Почта", 0, "Тема", "<b>жирно</b> &amp; ok", vec![], HashMap::new(), 0);
    let b = notify(&c, "Чат", 0, "Привет", "x", vec![], HashMap::new(), 0);
    let a2 = notify(&c, "Почта", 0, "Ещё", "y", vec![], HashMap::new(), 0);
    assert!(a != 0 && a != b && b != a2);
    let l = list(&c);
    assert_eq!(l.len(), 3);
    assert_eq!(l.iter().find(|r| r.0 == a).unwrap().4, "жирно & ok");
    // группировка: две «Почта» рядом
    let apps: Vec<&str> = l.iter().map(|r| r.1.as_str()).collect();
    assert_eq!(apps, vec!["Почта", "Почта", "Чат"]);
    // replaces_id сохраняет id и не добавляет запись
    let r = notify(&c, "Почта", a, "Обновлено", "z", vec![], HashMap::new(), 0);
    assert_eq!(r, a);
    let l = list(&c);
    assert_eq!(l.len(), 3);
    assert_eq!(l.iter().find(|x| x.0 == a).unwrap().3, "Обновлено");
    // Dismiss
    let _: () = n9(&c).call("Dismiss", &(a,)).unwrap();
    assert_eq!(list(&c).len(), 2);
    let _: () = n9(&c).call("DismissAll", &()).unwrap();
    assert!(list(&c).is_empty());
}

#[test]
fn groups_mail_and_chat() {
    let e = setup("groups");
    let c = client(&e);
    // Чат старше, две «Почта» новее и многочисленнее — первая группа однозначна при обоих порядках store.
    let chat = notify(&c, "Чат", 0, "Привет", "b", vec![], HashMap::new(), 0);
    let m1 = notify(&c, "Почта", 0, "Письмо", "a", vec![], HashMap::new(), 0);
    let m2 = notify(&c, "Почта", 0, "Ещё", "c", vec![], HashMap::new(), 0);
    type G = (String, String, u32, Vec<u32>);
    let groups: Vec<G> = n9(&c).call("Groups", &()).unwrap();
    assert_eq!(groups.len(), 2, "{groups:?}");
    let mail = groups.iter().find(|g| g.1 == "Почта").expect("группа Почта");
    let chat_g = groups.iter().find(|g| g.1 == "Чат").expect("группа Чат");
    assert!(mail.2 >= 2, "count почты");
    assert_eq!(mail.3.len() as u32, mail.2);
    assert!(mail.3.contains(&m1) && mail.3.contains(&m2), "ids почты {:?}", mail.3);
    assert_eq!(chat_g.2, 1);
    assert_eq!(chat_g.3, vec![chat]);
    assert_eq!(groups[0].1, "Почта", "сначала большая или более свежая");
    assert!(groups[0].2 >= 2);
    assert_eq!(groups[1].1, "Чат");
    let out = Command::new(env!("CARGO_BIN_EXE_n9-notifyctl"))
        .arg("groups")
        .env("DBUS_SESSION_BUS_ADDRESS", &e.addr)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines.len(), 2, "{text}");
    let mail_line = lines.iter().find(|l| l.split('\t').nth(2) == Some("Почта")).expect("строка Почта");
    let parts: Vec<&str> = mail_line.split('\t').collect();
    assert_eq!(parts.len(), 4, "{mail_line}");
    assert!(parts[0].parse::<u32>().unwrap() >= 2);
    let ids: Vec<u32> = parts[3].split(',').map(|s| s.parse().unwrap()).collect();
    assert!(ids.contains(&m1) && ids.contains(&m2));
    assert!(lines.iter().any(|l| l.split('\t').nth(2) == Some("Чат")));
}

#[test]
fn actions_signal_and_close_reason() {
    let e = setup("act");
    let c = client(&e);
    let rx_act = sig_iter(&e, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "ActionInvoked");
    let rx_closed = sig_iter(&e, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "NotificationClosed");
    let id = notify(&c, "App", 0, "s", "b", vec!["default", "Открыть", "reply", "Ответить"], HashMap::new(), 0);
    // неверное действие
    let r: zbus::Result<()> = n9(&c).call("Invoke", &(id, "nope"));
    assert!(r.is_err());
    let _: () = n9(&c).call("Invoke", &(id, "reply")).unwrap();
    let m = rx_act.recv_timeout(Duration::from_secs(5)).expect("ActionInvoked");
    let (sid, key): (u32, String) = m.body().deserialize().unwrap();
    assert_eq!((sid, key.as_str()), (id, "reply"));
    let m = rx_closed.recv_timeout(Duration::from_secs(5)).expect("NotificationClosed");
    let (cid, reason): (u32, u32) = m.body().deserialize().unwrap();
    assert_eq!((cid, reason), (id, 2));
    assert!(list(&c).is_empty());
}

#[test]
fn close_notification_reason3_and_expire_reason1() {
    let e = setup("close");
    let c = client(&e);
    let rx = sig_iter(&e, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "NotificationClosed");
    let id = notify(&c, "A", 0, "s", "", vec![], HashMap::new(), 0);
    let _: () = fdo(&c).call("CloseNotification", &(id,)).unwrap();
    let (cid, r): (u32, u32) = rx.recv_timeout(Duration::from_secs(5)).unwrap().body().deserialize().unwrap();
    assert_eq!((cid, r), (id, 3));
    // истечение
    let rx = sig_iter(&e, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "NotificationClosed");
    let id2 = notify(&c, "A", 0, "s", "", vec![], HashMap::new(), 300);
    let (cid, r): (u32, u32) = rx.recv_timeout(Duration::from_secs(5)).unwrap().body().deserialize().unwrap();
    assert_eq!((cid, r), (id2, 1));
    assert!(list(&c).is_empty());
}

#[test]
fn limit_50() {
    let e = setup("limit");
    let c = client(&e);
    for i in 0..55 {
        notify(&c, "A", 0, &format!("n{i}"), "", vec![], HashMap::new(), 0);
    }
    let l = list(&c);
    assert_eq!(l.len(), 50);
    assert_eq!(l[0].3, "n54");
    assert_eq!(l[49].3, "n5");
}

#[test]
fn dnd_popup() {
    let e = setup("dnd");
    let c = client(&e);
    let rx = sig_iter(&e, "org.n9.Notifications1", "/org/n9/Notifications", "Popup");
    // обычное — Popup приходит
    let id = notify(&c, "A", 0, "s", "", vec![], HashMap::new(), 0);
    let (pid,): (u32,) = rx.recv_timeout(Duration::from_secs(5)).unwrap().body().deserialize().unwrap();
    assert_eq!(pid, id);
    n9(&c).set_property("DoNotDisturb", true).unwrap();
    let v: bool = n9(&c).get_property("DoNotDisturb").unwrap();
    assert!(v);
    // при DND: обычное — без Popup, критичное и звонок — с Popup
    let rx = sig_iter(&e, "org.n9.Notifications1", "/org/n9/Notifications", "Popup");
    notify(&c, "A", 0, "тихо", "", vec![], HashMap::new(), 0);
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err(), "Popup при DND");
    assert_eq!(list(&c).len(), 2, "в списке остаётся");
    let mut h = HashMap::new();
    h.insert("urgency", Value::U8(2));
    let crit = notify(&c, "A", 0, "срочно", "", vec![], h, 0);
    let (pid,): (u32,) = rx.recv_timeout(Duration::from_secs(5)).unwrap().body().deserialize().unwrap();
    assert_eq!(pid, crit);
    let rx = sig_iter(&e, "org.n9.Notifications1", "/org/n9/Notifications", "Popup");
    let mut h = HashMap::new();
    h.insert("category", Value::from("x-n9.call"));
    let call = notify(&c, "Phone", 0, "звонок", "", vec![], h, 0);
    let (pid,): (u32,) = rx.recv_timeout(Duration::from_secs(5)).unwrap().body().deserialize().unwrap();
    assert_eq!(pid, call);
}

#[test]
fn persistence_and_image() {
    let mut e = setup("persist");
    let c = client(&e);
    let mut h: HashMap<&str, Value> = HashMap::new();
    // 2x1 RGB, rowstride 8 (с мусором в конце строки)
    let data: Vec<u8> = vec![255, 0, 0, 0, 255, 0, 9, 9];
    h.insert("image-data", Value::from((2i32, 1i32, 8i32, false, 8i32, 3i32, data)));
    h.insert("desktop-entry", Value::from("org.test.App"));
    let id = notify(&c, "Pic", 0, "с картинкой", "", vec!["default", "Да"], h, 0);
    let png = e.dir.join(format!("cache/n9/notif/{id}.png"));
    assert!(png.exists(), "png в кэше");
    assert_eq!(&std::fs::read(&png).unwrap()[1..4], b"PNG");
    let l = list(&c);
    assert_eq!(l[0].2, png.to_string_lossy());
    n9(&c).set_property("DoNotDisturb", true).unwrap();
    drop(c);
    start_daemon(&mut e, &["--no-sound"]);
    let c = client(&e);
    let l = list(&c);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].0, id);
    assert_eq!(l[0].3, "с картинкой");
    assert_eq!(l[0].5, vec!["default".to_string(), "Да".to_string()]);
    let dnd: bool = n9(&c).get_property("DoNotDisturb").unwrap();
    assert!(dnd, "DND сохранился");
    // id не переиспользуется
    let id2 = notify(&c, "Pic", 0, "ещё", "", vec![], HashMap::new(), 0);
    assert!(id2 > id);
    let _: () = n9(&c).call("Dismiss", &(id,)).unwrap();
    assert!(!png.exists(), "png удалён при закрытии");
}

#[test]
fn notify_send_cli() {
    if Command::new("notify-send").arg("--version").stdout(Stdio::null()).status().is_err() {
        eprintln!("notify-send нет — пропуск");
        return;
    }
    let e = setup("cli");
    let st = Command::new("notify-send")
        .args(["-a", "cliapp", "-u", "critical", "-c", "email", "Заголовок", "Тело <b>x</b>"])
        .env("DBUS_SESSION_BUS_ADDRESS", &e.addr)
        .status()
        .unwrap();
    assert!(st.success());
    let c = client(&e);
    let l = list(&c);
    assert_eq!(l.len(), 1);
    assert_eq!((l[0].1.as_str(), l[0].3.as_str(), l[0].4.as_str()), ("cliapp", "Заголовок", "Тело x"));
    let info: (u8, String, String, String, String, bool) = n9(&c).call("GetInfo", &(l[0].0,)).unwrap();
    assert_eq!((info.0, info.1.as_str()), (2, "email"));
    // n9-notifyctl
    let out = Command::new(env!("CARGO_BIN_EXE_n9-notifyctl")).arg("list").env("DBUS_SESSION_BUS_ADDRESS", &e.addr).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Заголовок"));
    let out = Command::new(env!("CARGO_BIN_EXE_n9-notifyctl")).arg("history").env("DBUS_SESSION_BUS_ADDRESS", &e.addr).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Заголовок"), "history = list");
    let st = Command::new(env!("CARGO_BIN_EXE_n9-notifyctl")).args(["dismiss", "all"]).env("DBUS_SESSION_BUS_ADDRESS", &e.addr).status().unwrap();
    assert!(st.success());
    assert!(list(&c).is_empty());
}

#[test]
fn name_taken_and_test_name() {
    let mut e = setup("name");
    // второй экземпляр должен честно выйти с ненулевым кодом
    let out = Command::new(env!("CARGO_BIN_EXE_n9-notifyd"))
        .env("DBUS_SESSION_BUS_ADDRESS", &e.addr)
        .env("XDG_STATE_HOME", e.dir.join("s2"))
        .env("XDG_CACHE_HOME", e.dir.join("c2"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("занято"));
    // --test-name при занятом основном: свой имя, работает
    let t = Command::new(env!("CARGO_BIN_EXE_n9-notifyd"))
        .arg("--test-name")
        .env("DBUS_SESSION_BUS_ADDRESS", &e.addr)
        .env("XDG_STATE_HOME", e.dir.join("s3"))
        .env("XDG_CACHE_HOME", e.dir.join("c3"))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    struct K(Child);
    impl Drop for K {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _k = K(t);
    let c = client(&e);
    let mut ok = false;
    for _ in 0..100 {
        let r: zbus::Result<(String, String, String, String)> = Proxy::new(&c, "org.n9.TestNotifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications")
            .unwrap()
            .call("GetServerInformation", &());
        if r.is_ok() {
            ok = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ok);
    let _ = &mut e;
    let _: Option<OwnedValue> = None;
}
