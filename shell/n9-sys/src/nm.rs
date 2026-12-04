//! NetworkManager через D-Bus. Чтение — GetAll (по одному вызову на объект), действия — методы NM.
use crate::dbusutil::*;
use crate::status::{AccessPoint, NetStatus};
use std::collections::HashMap;
use zbus::blocking::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};

pub const DEST: &str = "org.freedesktop.NetworkManager";
pub const ROOT: &str = "/org/freedesktop/NetworkManager";
const I_NM: &str = "org.freedesktop.NetworkManager";
const I_DEV: &str = "org.freedesktop.NetworkManager.Device";
const I_WIFI: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const I_AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const SETTINGS: &str = "/org/freedesktop/NetworkManager/Settings";
const I_SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const I_CONN: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const DEVTYPE_WIFI: u32 = 2;
const DEV_ACTIVATED: u32 = 100;

fn none_path() -> &'static str {
    "/"
}

/// Читатель состояния с кэшем пути Wi‑Fi устройства и активной точки.
pub struct NmReader {
    pub wifi_dev: Option<String>,
    pub active_ap: Option<String>,
}

impl NmReader {
    pub fn new() -> Self {
        NmReader { wifi_dev: None, active_ap: None }
    }

    pub fn read(&mut self, c: &Connection) -> NetStatus {
        let Ok(root) = get_all(c, DEST, ROOT, I_NM) else {
            self.wifi_dev = None;
            self.active_ap = None;
            return NetStatus::default();
        };
        let mut s = NetStatus {
            present: true,
            wifi_enabled: p(&root, "WirelessEnabled").unwrap_or(false),
            wwan_enabled: p(&root, "WwanEnabled").unwrap_or(false),
            primary_type: p_str(&root, "PrimaryConnectionType"),
            ..Default::default()
        };
        if self.wifi_dev.is_none() {
            self.wifi_dev = find_wifi_device(c).ok().flatten();
        }
        self.active_ap = None;
        if let Some(dev) = self.wifi_dev.clone() {
            match get_all(c, DEST, &dev, I_WIFI) {
                Ok(w) => {
                    let ap: String = p::<OwnedObjectPath>(&w, "ActiveAccessPoint")
                        .map(|o| o.to_string())
                        .unwrap_or_else(|| none_path().into());
                    let activated = get_all(c, DEST, &dev, I_DEV)
                        .ok()
                        .and_then(|d| p::<u32>(&d, "State"))
                        .map(|st| st == DEV_ACTIVATED)
                        .unwrap_or(false);
                    if !is_path_none(&ap) {
                        if let Ok(a) = get_all(c, DEST, &ap, I_AP) {
                            s.wifi_ssid = p_bytes_str(&a, "Ssid");
                            s.wifi_strength = p::<u8>(&a, "Strength").unwrap_or(0);
                            s.wifi_connected = activated;
                        }
                        self.active_ap = Some(ap);
                    }
                }
                Err(_) => self.wifi_dev = None, // устройство исчезло — найдём заново
            }
        }
        s
    }
}

impl Default for NmReader {
    fn default() -> Self {
        Self::new()
    }
}

pub fn find_wifi_device(c: &Connection) -> Result<Option<String>> {
    let m = c.call_method(Some(DEST), ROOT, Some(I_NM), "GetDevices", &())?;
    let devs: Vec<OwnedObjectPath> = m.body().deserialize()?;
    for d in devs {
        if let Ok(props) = get_all(c, DEST, d.as_str(), I_DEV) {
            if p::<u32>(&props, "DeviceType") == Some(DEVTYPE_WIFI) {
                return Ok(Some(d.to_string()));
            }
        }
    }
    Ok(None)
}

pub fn set_wifi_enabled(c: &Connection, on: bool) -> Result<()> {
    set_prop(c, DEST, ROOT, I_NM, "WirelessEnabled", Value::from(on))
}

pub fn set_wwan_enabled(c: &Connection, on: bool) -> Result<()> {
    set_prop(c, DEST, ROOT, I_NM, "WwanEnabled", Value::from(on))
}

fn wifi_dev(c: &Connection) -> Result<String> {
    find_wifi_device(c)?.ok_or_else(|| Error::Failure("нет Wi‑Fi устройства".into()))
}

/// Попросить NM пересканировать эфир (результат придёт сигналами AccessPointAdded/LastScan).
pub fn request_scan(c: &Connection) -> Result<()> {
    let dev = wifi_dev(c)?;
    let opts: HashMap<&str, Value> = HashMap::new();
    c.call_method(Some(DEST), dev.as_str(), Some(I_WIFI), "RequestScan", &(opts,))?;
    Ok(())
}

/// Сохранённые Wi‑Fi профили: (путь профиля, SSID).
pub fn saved_wifi(c: &Connection) -> Result<Vec<(String, String)>> {
    let m = c.call_method(Some(DEST), SETTINGS, Some(I_SETTINGS), "ListConnections", &())?;
    let list: Vec<OwnedObjectPath> = m.body().deserialize()?;
    let mut out = vec![];
    for path in list {
        let Ok(r) = c.call_method(Some(DEST), path.as_str(), Some(I_CONN), "GetSettings", &()) else { continue };
        let Ok(s) = r.body().deserialize::<HashMap<String, Props>>() else { continue };
        if let Some(w) = s.get("802-11-wireless") {
            let ssid = p_bytes_str(w, "ssid");
            if !ssid.is_empty() {
                out.push((path.to_string(), ssid));
            }
        }
    }
    Ok(out)
}

/// Список точек доступа: по одной на SSID (лучший сигнал), сильные сверху.
pub fn access_points(c: &Connection) -> Result<Vec<AccessPoint>> {
    let dev = wifi_dev(c)?;
    let w = get_all(c, DEST, &dev, I_WIFI)?;
    let active: String = p::<OwnedObjectPath>(&w, "ActiveAccessPoint").map(|o| o.to_string()).unwrap_or_default();
    let m = c.call_method(Some(DEST), dev.as_str(), Some(I_WIFI), "GetAllAccessPoints", &())?;
    let aps: Vec<OwnedObjectPath> = m.body().deserialize()?;
    let saved: Vec<String> = saved_wifi(c).unwrap_or_default().into_iter().map(|x| x.1).collect();
    let mut best: HashMap<String, AccessPoint> = HashMap::new();
    for ap in aps {
        let Ok(a) = get_all(c, DEST, ap.as_str(), I_AP) else { continue };
        let ssid = p_bytes_str(&a, "Ssid");
        if ssid.is_empty() {
            continue;
        }
        let item = AccessPoint {
            secured: p::<u32>(&a, "Flags").unwrap_or(0) & 1 != 0
                || p::<u32>(&a, "WpaFlags").unwrap_or(0) != 0
                || p::<u32>(&a, "RsnFlags").unwrap_or(0) != 0,
            strength: p::<u8>(&a, "Strength").unwrap_or(0),
            active: ap.as_str() == active,
            saved: saved.contains(&ssid),
            path: ap.to_string(),
            ssid: ssid.clone(),
        };
        match best.get(&ssid) {
            Some(old) if old.active || old.strength >= item.strength && !item.active => {}
            _ => {
                best.insert(ssid, item);
            }
        }
    }
    let mut v: Vec<_> = best.into_values().collect();
    v.sort_by(|a, b| b.active.cmp(&a.active).then(b.strength.cmp(&a.strength)).then(a.ssid.cmp(&b.ssid)));
    Ok(v)
}

/// Подключиться к сети. Без пароля — использовать сохранённый профиль (или открытую сеть).
/// С паролем — создать (заменить) профиль WPA‑PSK/SAE. Возвращается сразу; ход подключения — по сигналам.
pub fn connect(c: &Connection, ssid: &str, password: Option<&str>) -> Result<()> {
    let dev = wifi_dev(c)?;
    let aps = access_points(c)?;
    let ap = aps.iter().find(|a| a.ssid == ssid);
    let ap_path = ap.map(|a| a.path.clone()).unwrap_or_else(|| "/".into());
    let saved = saved_wifi(c)?;
    let existing = saved.iter().find(|s| s.1 == ssid).map(|s| s.0.clone());
    let devp = ObjectPath::try_from(dev.as_str())?;
    let app = ObjectPath::try_from(ap_path.as_str())?;
    match (password, existing) {
        (None, Some(conn)) => {
            let cp = ObjectPath::try_from(conn.as_str())?;
            c.call_method(Some(DEST), ROOT, Some(I_NM), "ActivateConnection", &(cp, devp, app))?;
        }
        (pw, existing) => {
            if pw.is_some() {
                if let Some(old) = existing {
                    let _ = c.call_method(Some(DEST), old.as_str(), Some(I_CONN), "Delete", &());
                }
            }
            let mut wireless: HashMap<&str, Value> = HashMap::new();
            wireless.insert("ssid", Value::from(ssid.as_bytes().to_vec()));
            wireless.insert("mode", Value::from("infrastructure"));
            let mut conn: HashMap<&str, Value> = HashMap::new();
            conn.insert("type", Value::from("802-11-wireless"));
            conn.insert("id", Value::from(ssid));
            conn.insert("autoconnect", Value::from(true));
            let mut settings: HashMap<&str, HashMap<&str, Value>> = HashMap::new();
            settings.insert("connection", conn);
            settings.insert("802-11-wireless", wireless);
            if let Some(pw) = pw {
                let mut sec: HashMap<&str, Value> = HashMap::new();
                let sae_only = ap.map(|a| a.secured).unwrap_or(true) && ap_is_sae_only(c, &ap_path);
                sec.insert("key-mgmt", Value::from(if sae_only { "sae" } else { "wpa-psk" }));
                sec.insert("psk", Value::from(pw));
                settings.insert("802-11-wireless-security", sec);
                settings.get_mut("802-11-wireless").unwrap().insert("security", Value::from("802-11-wireless-security"));
            }
            c.call_method(Some(DEST), ROOT, Some(I_NM), "AddAndActivateConnection", &(settings, devp, app))?;
        }
    }
    Ok(())
}

// SAE (WPA3‑Personal) без PSK: флаги key-mgmt в RsnFlags (0x400 = SAE, 0x100 = PSK).
fn ap_is_sae_only(c: &Connection, ap: &str) -> bool {
    if is_path_none(ap) {
        return false;
    }
    get_all(c, DEST, ap, I_AP)
        .ok()
        .and_then(|a| p::<u32>(&a, "RsnFlags"))
        .map(|f| f & 0x400 != 0 && f & 0x100 == 0)
        .unwrap_or(false)
}

/// Забыть сеть: удалить все сохранённые профили с этим SSID. Возвращает число удалённых.
pub fn forget(c: &Connection, ssid: &str) -> Result<usize> {
    let mut n = 0;
    for (path, s) in saved_wifi(c)? {
        if s == ssid {
            c.call_method(Some(DEST), path.as_str(), Some(I_CONN), "Delete", &())?;
            n += 1;
        }
    }
    Ok(n)
}

/// Отключить Wi‑Fi устройство от текущей сети (профиль остаётся).
pub fn disconnect(c: &Connection) -> Result<()> {
    let dev = wifi_dev(c)?;
    c.call_method(Some(DEST), dev.as_str(), Some(I_DEV), "Disconnect", &())?;
    Ok(())
}
