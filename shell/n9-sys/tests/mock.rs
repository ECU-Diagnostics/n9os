//! Моки NM и BlueZ на частной шине (dbus-daemon запускается на время теста).
use n9_sys::{bluez, nm, Config, Watcher};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::blocking::{connection::Builder, Connection};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

struct Bus {
    child: Child,
    addr: String,
    _conf: std::path::PathBuf,
}
impl Bus {
    fn start(tag: &str) -> Bus {
        let conf = std::env::temp_dir().join(format!("n9sys-bus-{}-{}.conf", tag, std::process::id()));
        let mut f = std::fs::File::create(&conf).unwrap();
        write!(
            f,
            r#"<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"#
        )
        .unwrap();
        let mut child = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1", "--config-file"])
            .arg(&conf)
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut addr = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut addr).unwrap();
        Bus { child, addr: addr.trim().to_string(), _conf: conf }
    }
    fn conn(&self) -> Builder<'static> {
        Builder::address(self.addr.as_str()).unwrap()
    }
}
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self._conf);
    }
}

fn op(s: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(s).unwrap()
}

// ---------- NetworkManager ----------
#[derive(Default)]
struct NmState {
    wifi: bool,
    wwan: bool,
    scans: u32,
}
struct MockNm(Arc<Mutex<NmState>>);
#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl MockNm {
    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        self.0.lock().unwrap().wifi
    }
    #[zbus(property)]
    fn set_wireless_enabled(&mut self, v: bool) {
        self.0.lock().unwrap().wifi = v;
    }
    #[zbus(property)]
    fn wwan_enabled(&self) -> bool {
        self.0.lock().unwrap().wwan
    }
    #[zbus(property)]
    fn set_wwan_enabled(&mut self, v: bool) {
        self.0.lock().unwrap().wwan = v;
    }
    #[zbus(property)]
    fn primary_connection_type(&self) -> String {
        "802-11-wireless".into()
    }
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        vec![op("/org/freedesktop/NetworkManager/Devices/1")]
    }
}
struct MockDev;
#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl MockDev {
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        2
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        100
    }
}
struct MockWifi(Arc<Mutex<NmState>>);
#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl MockWifi {
    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        op("/org/freedesktop/NetworkManager/AccessPoint/1")
    }
    fn request_scan(&self, _opts: HashMap<String, OwnedValue>) {
        self.0.lock().unwrap().scans += 1;
    }
    fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
        vec![op("/org/freedesktop/NetworkManager/AccessPoint/1"), op("/org/freedesktop/NetworkManager/AccessPoint/2")]
    }
}
struct MockAp(&'static str, u8, u32);
#[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
impl MockAp {
    #[zbus(property)]
    fn ssid(&self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }
    #[zbus(property)]
    fn strength(&self) -> u8 {
        self.1
    }
    #[zbus(property)]
    fn flags(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn wpa_flags(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn rsn_flags(&self) -> u32 {
        self.2
    }
}
struct MockSettings;
#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl MockSettings {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        vec![]
    }
}

#[test]
fn nm_mock_state_events_and_actions() {
    let bus = Bus::start("nm");
    let st = Arc::new(Mutex::new(NmState { wifi: true, wwan: true, scans: 0 }));
    let _srv = bus
        .conn()
        .name("org.freedesktop.NetworkManager")
        .unwrap()
        .serve_at("/org/freedesktop/NetworkManager", MockNm(st.clone()))
        .unwrap()
        .serve_at("/org/freedesktop/NetworkManager/Devices/1", MockDev)
        .unwrap()
        .serve_at("/org/freedesktop/NetworkManager/Devices/1", MockWifi(st.clone()))
        .unwrap()
        .serve_at("/org/freedesktop/NetworkManager/AccessPoint/1", MockAp("TestNet", 70, 0x100))
        .unwrap()
        .serve_at("/org/freedesktop/NetworkManager/AccessPoint/2", MockAp("Open", 40, 0))
        .unwrap()
        .serve_at("/org/freedesktop/NetworkManager/Settings", MockSettings)
        .unwrap()
        .build()
        .unwrap();
    let client: Connection = bus.conn().build().unwrap();
    let w = Watcher::start(Config { system: Some(client.clone()), session: None, audio_events: false }).unwrap();
    let s = w.snapshot();
    assert!(s.net.present && s.net.wifi_enabled && s.net.wwan_enabled);
    assert_eq!(s.net.wifi_ssid, "TestNet");
    assert_eq!(s.net.wifi_strength, 70);
    assert!(s.net.wifi_connected);
    assert_eq!(s.net.primary_type, "802-11-wireless");

    // выключение через API → сигнал PropertiesChanged → обновление статуса
    nm::set_wifi_enabled(&client, false).unwrap();
    let upd = w.recv_timeout(Duration::from_secs(3)).expect("нет события");
    assert!(!upd.net.wifi_enabled);
    assert!(!st.lock().unwrap().wifi);

    nm::request_scan(&client).unwrap();
    assert_eq!(st.lock().unwrap().scans, 1);
    let aps = nm::access_points(&client).unwrap();
    assert_eq!(aps.len(), 2);
    assert_eq!(aps[0].ssid, "TestNet");
    assert!(aps[0].active && aps[0].secured);
    assert!(!aps[1].secured);
}

// ---------- BlueZ ----------
#[derive(Default)]
struct BtState {
    powered: bool,
    discovering: bool,
    connected: bool,
}
type S = Arc<Mutex<BtState>>;
struct ObjMgr(S);
#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl ObjMgr {
    fn get_managed_objects(&self) -> HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> {
        let s = self.0.lock().unwrap();
        let ov = |v: Value| OwnedValue::try_from(v).unwrap();
        let mut adapter = HashMap::new();
        adapter.insert("Powered".to_string(), ov(Value::from(s.powered)));
        adapter.insert("Discovering".to_string(), ov(Value::from(s.discovering)));
        let mut dev = HashMap::new();
        dev.insert("Address".to_string(), ov(Value::from("AA:BB:CC:DD:EE:FF")));
        dev.insert("Alias".to_string(), ov(Value::from("Наушники")));
        dev.insert("Paired".to_string(), ov(Value::from(true)));
        dev.insert("Connected".to_string(), ov(Value::from(s.connected)));
        let mut out = HashMap::new();
        out.insert(op("/org/bluez/hci0"), HashMap::from([("org.bluez.Adapter1".to_string(), adapter)]));
        out.insert(op("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"), HashMap::from([("org.bluez.Device1".to_string(), dev)]));
        out
    }
}
struct Adapter(S);
#[zbus::interface(name = "org.bluez.Adapter1")]
impl Adapter {
    #[zbus(property)]
    fn powered(&self) -> bool {
        self.0.lock().unwrap().powered
    }
    #[zbus(property)]
    fn set_powered(&mut self, v: bool) {
        self.0.lock().unwrap().powered = v;
    }
    #[zbus(property)]
    fn discovering(&self) -> bool {
        self.0.lock().unwrap().discovering
    }
    fn start_discovery(&self) {
        self.0.lock().unwrap().discovering = true;
    }
}
struct Dev(S);
#[zbus::interface(name = "org.bluez.Device1")]
impl Dev {
    #[zbus(property)]
    fn connected(&self) -> bool {
        self.0.lock().unwrap().connected
    }
    async fn connect(&self, #[zbus(signal_emitter)] ctx: zbus::object_server::SignalEmitter<'_>) {
        self.0.lock().unwrap().connected = true;
        let _ = self.connected_changed(&ctx).await;
    }
    #[zbus(property)]
    fn trusted(&self) -> bool {
        true
    }
}

#[test]
fn bluez_mock_state_events_and_actions() {
    let bus = Bus::start("bt");
    let st: S = Arc::new(Mutex::new(BtState::default()));
    let _srv = bus
        .conn()
        .name("org.bluez")
        .unwrap()
        .serve_at("/", ObjMgr(st.clone()))
        .unwrap()
        .serve_at("/org/bluez/hci0", Adapter(st.clone()))
        .unwrap()
        .serve_at("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF", Dev(st.clone()))
        .unwrap()
        .build()
        .unwrap();
    let client: Connection = bus.conn().build().unwrap();
    let w = Watcher::start(Config { system: Some(client.clone()), session: None, audio_events: false }).unwrap();
    let s = w.snapshot();
    assert!(s.bt.present && !s.bt.powered);
    assert!(!s.net.present, "NM нет на шине");

    bluez::set_powered(&client, true).unwrap();
    let upd = w.recv_timeout(Duration::from_secs(3)).expect("нет события питания");
    assert!(upd.bt.powered);

    let devs = bluez::devices(&client).unwrap();
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].name, "Наушники");
    assert!(devs[0].paired && !devs[0].connected);

    bluez::connect(&client, "AA:BB:CC:DD:EE:FF").unwrap();
    let upd = w.recv_timeout(Duration::from_secs(3)).expect("нет события подключения");
    assert_eq!(upd.bt.connected_count, 1);
    assert_eq!(upd.bt.connected_name, "Наушники");
}
