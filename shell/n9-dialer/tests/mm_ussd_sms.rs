//! SMS и USSD на частном dbus-daemon. Номер вымышленный. Системную шину не открываем.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use zbus::blocking::connection::Builder as ConnBuilder;
use zbus::blocking::fdo::{ObjectManagerProxy, PropertiesProxy};
use zbus::blocking::{Connection, Proxy};
use zbus::names::InterfaceName;
use zbus::zvariant::{OwnedObjectPath, Value};

use n9_dialer::mm_mock;

const MM_NAME: &str = "org.freedesktop.ModemManager1";
const MM_ROOT: &str = "/org/freedesktop/ModemManager1";
const IFACE_MSG: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
const IFACE_SMS: &str = "org.freedesktop.ModemManager1.Sms";
const IFACE_USSD: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp.Ussd";
const NUMBER: &str = "+996555010203";

struct Daemon(Option<Child>);

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn dbus_on_path() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join("dbus-daemon").is_file())
}

fn prop_u32(conn: &Connection, path: &str, iface: &'static str, name: &'static str) -> u32 {
    let props = PropertiesProxy::new(conn, MM_NAME, path)
        .unwrap_or_else(|e| panic!("Properties: {e}"));
    let iface = InterfaceName::try_from(iface).unwrap_or_else(|e| panic!("интерфейс: {e}"));
    let v = props
        .get(iface, name)
        .unwrap_or_else(|e| panic!("Get {name}: {e}"));
    u32::try_from(&v).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn prop_str(conn: &Connection, path: &str, iface: &'static str, name: &'static str) -> String {
    let props = PropertiesProxy::new(conn, MM_NAME, path)
        .unwrap_or_else(|e| panic!("Properties: {e}"));
    let iface = InterfaceName::try_from(iface).unwrap_or_else(|e| panic!("интерфейс: {e}"));
    let v = props
        .get(iface, name)
        .unwrap_or_else(|e| panic!("Get {name}: {e}"));
    let s: &str = <&str>::try_from(&v).unwrap_or_else(|e| panic!("{name}: {e}"));
    s.to_string()
}

fn modem_path(conn: &Connection) -> String {
    let om = ObjectManagerProxy::new(conn, MM_NAME, MM_ROOT)
        .unwrap_or_else(|e| panic!("ObjectManager: {e}"));
    let objects = om
        .get_managed_objects()
        .unwrap_or_else(|e| panic!("GetManagedObjects: {e}"));
    for (path, ifaces) in objects {
        if ifaces.keys().any(|n| n.as_str() == IFACE_MSG) {
            return path.as_str().to_string();
        }
    }
    panic!("модем с Messaging не найден")
}

fn sms_list(conn: &Connection, modem: &str) -> Vec<OwnedObjectPath> {
    let messaging = Proxy::new(conn, MM_NAME, modem, IFACE_MSG)
        .unwrap_or_else(|e| panic!("Messaging: {e}"));
    messaging
        .call("List", &())
        .unwrap_or_else(|e| panic!("List: {e}"))
}

#[test]
fn mm_ussd_and_sms() {
    if !dbus_on_path() {
        panic!("нет dbus-daemon");
    }
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap_or_else(|e| panic!("нет dbus-daemon: {e}"));
    let stdout = child.stdout.take().expect("stdout dbus-daemon");
    let daemon = Daemon(Some(child));
    // Пайп держим до конца: иначе демон может получить SIGPIPE.
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .unwrap_or_else(|e| panic!("адрес dbus-daemon: {e}"));
    let addr = line.trim().to_string();
    if addr.is_empty() || addr.contains("system_bus") {
        panic!("частный адрес dbus-daemon, не системная шина");
    }

    // set_var unsafe с Rust 1.87; до других потоков теста шины ещё нет.
    unsafe {
        std::env::set_var("N9_MM_MOCK_OK", "1");
    }

    let mock = mm_mock::spawn(&addr).unwrap_or_else(|e| panic!("мок: {e}"));
    let conn = ConnBuilder::address(addr.as_str())
        .unwrap_or_else(|e| panic!("адрес клиента: {e}"))
        .build()
        .unwrap_or_else(|e| panic!("клиент: {e}"));
    let modem = modem_path(&conn);
    let ussd = Proxy::new(&conn, MM_NAME, modem.as_str(), IFACE_USSD)
        .unwrap_or_else(|e| panic!("Ussd: {e}"));

    let reply: String = ussd
        .call("Initiate", &("*100#",))
        .unwrap_or_else(|e| panic!("Initiate: {e}"));
    assert_eq!(reply, "Баланс: 50 с");
    assert_eq!(prop_u32(&conn, modem.as_str(), IFACE_USSD, "State"), 0);

    mock.set_ussd_reply("*100#", "Баланс: 7 с")
        .unwrap_or_else(|e| panic!("SetUssdReply: {e}"));
    let reply: String = ussd
        .call("Initiate", &("*100#",))
        .unwrap_or_else(|e| panic!("Initiate повтор: {e}"));
    assert_eq!(reply, "Баланс: 7 с");
    assert_eq!(prop_u32(&conn, modem.as_str(), IFACE_USSD, "State"), 0);
    ussd.call_method("Cancel", &())
        .unwrap_or_else(|e| panic!("Cancel: {e}"));
    assert_eq!(prop_u32(&conn, modem.as_str(), IFACE_USSD, "State"), 0);

    let injected = mock
        .inject_sms(NUMBER, "тест входящего")
        .unwrap_or_else(|e| panic!("InjectSms: {e}"));
    assert!(
        injected.starts_with("/org/freedesktop/ModemManager1/SMS/"),
        "путь SMS: {injected}"
    );
    let listed = sms_list(&conn, modem.as_str());
    assert!(
        listed.iter().any(|p| p.as_str() == injected),
        "List не содержит входящее"
    );
    assert_eq!(prop_str(&conn, &injected, IFACE_SMS, "Number"), NUMBER);
    assert_eq!(prop_str(&conn, &injected, IFACE_SMS, "Text"), "тест входящего");
    assert_eq!(prop_u32(&conn, &injected, IFACE_SMS, "State"), 3);
    assert_eq!(prop_u32(&conn, &injected, IFACE_SMS, "PduType"), 1);

    let messaging = Proxy::new(&conn, MM_NAME, modem.as_str(), IFACE_MSG)
        .unwrap_or_else(|e| panic!("Messaging: {e}"));
    let text = "тест исходящего";
    let mut body: HashMap<&str, Value<'_>> = HashMap::new();
    body.insert("number", Value::from(NUMBER));
    body.insert("text", Value::from(text));
    let created: OwnedObjectPath = messaging
        .call("Create", &(body,))
        .unwrap_or_else(|e| panic!("Create: {e}"));
    assert_eq!(prop_u32(&conn, created.as_str(), IFACE_SMS, "State"), 4);
    let sms = Proxy::new(&conn, MM_NAME, created.as_str(), IFACE_SMS)
        .unwrap_or_else(|e| panic!("Sms: {e}"));
    sms.call_method("Send", &())
        .unwrap_or_else(|e| panic!("Send: {e}"));
    assert_eq!(prop_u32(&conn, created.as_str(), IFACE_SMS, "State"), 5);
    assert_eq!(prop_str(&conn, created.as_str(), IFACE_SMS, "Number"), NUMBER);
    assert_eq!(prop_str(&conn, created.as_str(), IFACE_SMS, "Text"), text);
    assert_eq!(prop_u32(&conn, created.as_str(), IFACE_SMS, "PduType"), 2);
    let listed = sms_list(&conn, modem.as_str());
    assert!(
        listed.iter().any(|p| p.as_str() == created.as_str()),
        "List не содержит исходящее"
    );

    mock.shutdown();
    drop(conn);
    drop(reader);
    drop(daemon);
}
