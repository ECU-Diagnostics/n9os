//! NetworkManager: чтение снимка и точечные действия Wi‑Fi / WWAN / точки доступа.
//! Пароль уходит только в свойство `psk` и из ошибок вырезается. nmcli — запасное чтение.
//! Модем и перезапуск NetworkManager не трогаем.

use std::collections::{HashMap, HashSet};
use std::process::Command;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const DEST: &str = "org.freedesktop.NetworkManager";
const NM_ROOT: &str = "/org/freedesktop/NetworkManager";
const SETTINGS: &str = "/org/freedesktop/NetworkManager/Settings";
const I_NM: &str = "org.freedesktop.NetworkManager";
const I_DEV: &str = "org.freedesktop.NetworkManager.Device";
const I_WIFI: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const I_AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const I_SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const I_CONN: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const I_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const I_IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const NO_NM: &str = "Нет связи с NetworkManager";
const DEV_WIFI: u32 = 2;
const HOTSPOT_ID: &str = "N9 Hotspot";

type Props = HashMap<String, OwnedValue>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ap {
    pub ssid: String,
    pub signal: u8,
    pub security: String,
    pub active: bool,
    pub bssid: String,
    pub saved: bool,
    /// Частота точки, МГц. 0 — нет данных (в NM это свойство Frequency).
    pub frequency: u32,
}

#[derive(Clone, Debug)]
pub struct NmSnapshot {
    pub wifi_enabled: bool,
    pub wwan_enabled: bool,
    pub aps: Vec<Ap>,
    /// IPv4 активного Wi‑Fi из Ip4Config.AddressData. Пусто, если адреса нет.
    pub ipv4: String,
    /// Профиль «N9 Hotspot» сейчас в ActiveConnections.
    pub hotspot: bool,
    pub error: String,
}

impl Default for NmSnapshot {
    fn default() -> Self {
        Self {
            wifi_enabled: false,
            wwan_enabled: false,
            aps: Vec::new(),
            ipv4: String::new(),
            hotspot: false,
            error: String::new(),
        }
    }
}

/// `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY,BSSID[,FREQ] dev wifi`.
/// `\:` внутри поля — литеральное двоеточие. Пустой SSID пропускается.
/// Поле FREQ («5180 MHz») необязательно: нет его — `frequency` 0.
pub fn parse_nmcli_wifi(text: &str) -> Vec<Ap> {
    let mut aps = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let f = split_nmcli_fields(line);
        let ssid = f.get(1).map(|s| s.trim()).unwrap_or("");
        if ssid.is_empty() {
            continue;
        }
        let signal = f
            .get(2)
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0)
            .min(100) as u8;
        let security = f.get(3).map(|s| s.trim()).unwrap_or("");
        let security = if security == "--" { "" } else { security };
        let bssid = f.get(4).map(|s| s.trim().to_string()).unwrap_or_default();
        let active = f.first().is_some_and(|s| s.trim() == "*");
        let frequency = f.get(5).map(|s| parse_freq_mhz(s)).unwrap_or(0);
        aps.push(Ap {
            ssid: ssid.to_string(),
            signal,
            security: security.to_string(),
            active,
            bssid,
            saved: false,
            frequency,
        });
    }
    aps
}

/// `WIFI-HW:WIFI:WWAN-HW:WWAN`. Берутся поля 2 и 4 (индексы 1 и 3).
pub fn parse_nmcli_radio(text: &str) -> (bool, bool) {
    let Some(line) = text.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return (false, false);
    };
    let f = split_nmcli_fields(line);
    let on = |i: usize| {
        f.get(i)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("enabled"))
    };
    (on(1), on(3))
}

/// «5180 MHz», «2412» или «--». Нечисловой хвост отбрасывается.
pub fn parse_freq_mhz(text: &str) -> u32 {
    let t = text.trim();
    if t.is_empty() || t == "--" {
        return 0;
    }
    let mut digits = String::new();
    for ch in t.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            break;
        }
    }
    digits.parse().unwrap_or(0)
}

/// Строки nmcli `IP4.ADDRESS`: «192.168.1.20/24» или «IP4.ADDRESS[1]:192.168.1.20/24».
pub fn parse_nmcli_ipv4(text: &str) -> String {
    let mut raws = Vec::new();
    for line in text.lines() {
        for part in line.split(['|', ',']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let val = part.rsplit_once(':').map(|(_, v)| v.trim()).unwrap_or(part);
            raws.push(val.to_string());
        }
    }
    join_ipv4(&raws)
}

/// Склеивает IPv4, отбрасывая пустые и не-адреса. Префикс «/24» снимается.
pub fn join_ipv4(addrs: &[String]) -> String {
    let mut out = Vec::new();
    for raw in addrs {
        let Some(addr) = normalize_ipv4_token(raw) else {
            continue;
        };
        if !out.iter().any(|e: &String| e == &addr) {
            out.push(addr);
        }
    }
    out.join(", ")
}

/// Адрес из свойства NM `Addresses`: uint32 в сетевом порядке байт.
pub fn format_nm_addr(addr: u32) -> String {
    let b = addr.to_be_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

/// Первая колонка `nmcli -t -f DEVICE,TYPE,STATE dev`: тип ровно `wifi`.
/// Предпочитается `connected`, иначе первое wifi-устройство.
pub fn parse_nmcli_wifi_dev(text: &str) -> String {
    let mut fallback = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let f = split_nmcli_fields(line);
        if f.len() < 2 || f[1].trim() != "wifi" {
            continue;
        }
        let dev = f[0].trim();
        if dev.is_empty() {
            continue;
        }
        if fallback.is_empty() {
            fallback = dev.to_string();
        }
        if f.get(2).is_some_and(|s| s.trim() == "connected") {
            return dev.to_string();
        }
    }
    fallback
}

/// Активные профили nmcli: первая колонка NAME равна «N9 Hotspot».
pub fn parse_nmcli_hotspot(text: &str) -> bool {
    text.lines().any(|line| {
        let f = split_nmcli_fields(line.trim());
        f.first().is_some_and(|s| s.trim() == HOTSPOT_ID)
    })
}

pub(crate) fn sort_aps(aps: &mut [Ap]) {
    aps.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then(b.signal.cmp(&a.signal))
            .then(a.ssid.cmp(&b.ssid))
            .then(a.bssid.cmp(&b.bssid))
    });
}

pub struct NmClient {
    conn: Option<Connection>,
    /// Шину не открывали: `N9_DUMP` / `N9_DEMO`.
    skipped: bool,
}

impl NmClient {
    pub fn connect() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::offline();
        }
        match Connection::system() {
            Ok(conn) => Self {
                conn: Some(conn),
                skipped: false,
            },
            Err(_) => Self {
                conn: None,
                skipped: false,
            },
        }
    }

    pub(crate) fn offline() -> Self {
        Self {
            conn: None,
            skipped: true,
        }
    }

    pub fn snapshot(&self) -> NmSnapshot {
        if self.skipped {
            return NmSnapshot::default();
        }
        let Some(conn) = self.conn.as_ref() else {
            return nmcli_fallback(NO_NM.to_string());
        };
        match read_bus(conn) {
            Ok(s) => s,
            Err(e) => nmcli_fallback(e),
        }
    }

    pub fn set_wifi(&self, on: bool) -> Result<(), String> {
        self.set_flag("WirelessEnabled", on)
    }

    pub fn set_wwan(&self, on: bool) -> Result<(), String> {
        self.set_flag("WwanEnabled", on)
    }

    pub fn request_scan(&self) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        let conn = self.need()?;
        let dev = wifi_device(conn)?;
        let proxy = Proxy::new(conn, DEST, dev.as_str(), I_WIFI).map_err(net_err)?;
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        let _: () = proxy.call("RequestScan", &(opts,)).map_err(net_err)?;
        Ok(())
    }

    pub fn connect_wifi(&self, ssid: &str, password: Option<&str>) -> Result<(), String> {
        let result = self.connect_wifi_inner(ssid, password);
        match result {
            Ok(()) => Ok(()),
            Err(e) => Err(redact_error(e, password)),
        }
    }

    /// Удаляет одно сохранённое соединение с этим SSID. Остальные не трогает.
    pub fn forget(&self, ssid: &str) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        if ssid.is_empty() {
            return Err("Пустое имя сети".into());
        }
        let conn = self.need()?;
        let Some(path) = find_one_saved(conn, ssid)? else {
            return Err("Сеть не сохранена".into());
        };
        let proxy = Proxy::new(conn, DEST, path.as_str(), I_CONN).map_err(net_err)?;
        let _: () = proxy.call("Delete", &()).map_err(net_err)?;
        Ok(())
    }

    /// Профиль «N9 Hotspot» есть среди активных соединений. Wi‑Fi целиком не считается.
    pub fn hotspot_active(&self) -> bool {
        if self.skipped {
            return false;
        }
        let Some(conn) = self.conn.as_ref() else {
            return false;
        };
        hotspot_is_active(conn).unwrap_or(false)
    }

    /// AddConnection/Update профиля и ActivateConnection. Пароль только в `psk`.
    /// Короче 8 символов — ошибка до шины. `mutations_allowed() == false` — `Ok(())` и ничего.
    pub fn start_hotspot(&self, ssid: &str, psk: &str) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        if psk.chars().count() < 8 {
            return Err("Пароль короче 8 символов".into());
        }
        if ssid.is_empty() {
            return Err("Пустое имя сети".into());
        }
        match self.start_hotspot_inner(ssid, psk) {
            Ok(()) => Ok(()),
            Err(e) => Err(redact_error(e, Some(psk))),
        }
    }

    /// DeactivateConnection только активного профиля точки доступа. Радио Wi‑Fi и WWAN не трогает.
    pub fn stop_hotspot(&self) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        self.stop_hotspot_inner()
    }

    fn connect_wifi_inner(&self, ssid: &str, password: Option<&str>) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        if ssid.is_empty() {
            return Err("Пустое имя сети".into());
        }
        if password.is_some_and(|p| p.is_empty()) {
            return Err("Введите пароль".into());
        }
        let conn = self.need()?;
        let dev = wifi_device(conn)?;
        if let Some(path) = find_one_saved(conn, ssid)? {
            let proxy = Proxy::new(conn, DEST, NM_ROOT, I_NM).map_err(net_err)?;
            let cp = ObjectPath::try_from(path.as_str()).map_err(net_err)?;
            let dp = ObjectPath::try_from(dev.as_str()).map_err(net_err)?;
            let slash = ObjectPath::try_from("/").map_err(net_err)?;
            let _: OwnedObjectPath = proxy
                .call("ActivateConnection", &(cp, dp, slash))
                .map_err(net_err)?;
            return Ok(());
        }
        add_and_activate(conn, &dev, ssid, password)
    }

    fn start_hotspot_inner(&self, ssid: &str, psk: &str) -> Result<(), String> {
        let conn = self.need()?;
        let dev = wifi_device(conn)?;
        let path = {
            let settings = hotspot_settings(ssid, psk);
            if let Some(existing) = find_hotspot(conn)? {
                {
                    let proxy = Proxy::new(conn, DEST, existing.as_str(), I_CONN).map_err(net_err)?;
                    let _: () = proxy.call("Update", &(settings,)).map_err(net_err)?;
                }
                existing
            } else {
                let proxy = Proxy::new(conn, DEST, SETTINGS, I_SETTINGS).map_err(net_err)?;
                let created: OwnedObjectPath =
                    proxy.call("AddConnection", &(settings,)).map_err(net_err)?;
                created.to_string()
            }
        };
        let nm = Proxy::new(conn, DEST, NM_ROOT, I_NM).map_err(net_err)?;
        let cp = ObjectPath::try_from(path.as_str()).map_err(net_err)?;
        let dp = ObjectPath::try_from(dev.as_str()).map_err(net_err)?;
        let slash = ObjectPath::try_from("/").map_err(net_err)?;
        let _: OwnedObjectPath = nm
            .call("ActivateConnection", &(cp, dp, slash))
            .map_err(net_err)?;
        Ok(())
    }

    fn stop_hotspot_inner(&self) -> Result<(), String> {
        let conn = self.need()?;
        let Some(profile) = find_hotspot(conn)? else {
            return Ok(());
        };
        let nm = Proxy::new(conn, DEST, NM_ROOT, I_NM).map_err(net_err)?;
        for path in active_connection_paths(conn)? {
            let Ok(props) = get_all(conn, path.as_str(), I_ACTIVE) else {
                continue;
            };
            if prop_path(&props, "Connection") != profile {
                continue;
            }
            let op = ObjectPath::try_from(path.as_str()).map_err(net_err)?;
            let _: () = nm.call("DeactivateConnection", &(op,)).map_err(net_err)?;
        }
        Ok(())
    }

    fn set_flag(&self, name: &str, on: bool) -> Result<(), String> {
        if !crate::nav::mutations_allowed() {
            return Ok(());
        }
        let conn = self.need()?;
        let proxy = Proxy::new(conn, DEST, NM_ROOT, PROPS).map_err(net_err)?;
        let value = Value::from(on);
        let _: () = proxy.call("Set", &(I_NM, name, value)).map_err(net_err)?;
        Ok(())
    }

    fn need(&self) -> Result<&Connection, String> {
        self.conn.as_ref().ok_or_else(|| NO_NM.to_string())
    }
}

fn read_bus(conn: &Connection) -> Result<NmSnapshot, String> {
    let root = get_all(conn, NM_ROOT, I_NM)?;
    let mut snap = NmSnapshot {
        wifi_enabled: prop_bool(&root, "WirelessEnabled"),
        wwan_enabled: prop_bool(&root, "WwanEnabled"),
        aps: Vec::new(),
        ipv4: String::new(),
        hotspot: false,
        error: String::new(),
    };
    let (saved, hot_path) = saved_meta(conn).unwrap_or((HashSet::new(), None));
    if let Some(path) = hot_path {
        snap.hotspot = profile_is_active(conn, &path).unwrap_or(false);
    }
    let Some(dev) = wifi_device(conn).ok() else {
        return Ok(snap);
    };
    snap.ipv4 = read_device_ipv4(conn, &dev);
    if let Ok(aps) = read_aps(conn, &dev, &saved) {
        snap.aps = aps;
    }
    sort_aps(&mut snap.aps);
    Ok(snap)
}

fn wifi_device(conn: &Connection) -> Result<String, String> {
    let proxy = Proxy::new(conn, DEST, NM_ROOT, I_NM).map_err(net_err)?;
    let listed: Vec<OwnedObjectPath> = proxy.call("GetDevices", &()).unwrap_or_default();
    if let Some(path) = first_wifi(conn, &listed) {
        return Ok(path);
    }
    let all: Result<Vec<OwnedObjectPath>, _> = proxy.call("GetAllDevices", &());
    match all {
        Ok(all) => first_wifi(conn, &all).ok_or_else(|| "Нет устройства Wi‑Fi".into()),
        Err(e) if listed.is_empty() => Err(net_err(e)),
        Err(_) => Err("Нет устройства Wi‑Fi".into()),
    }
}

fn first_wifi(conn: &Connection, devs: &[OwnedObjectPath]) -> Option<String> {
    for d in devs {
        let Ok(props) = get_all(conn, d.as_str(), I_DEV) else {
            continue;
        };
        if prop_u32(&props, "DeviceType") == DEV_WIFI {
            return Some(d.to_string());
        }
    }
    None
}

fn read_aps(conn: &Connection, dev: &str, saved: &HashSet<String>) -> Result<Vec<Ap>, String> {
    let w = get_all(conn, dev, I_WIFI)?;
    let active = prop_path(&w, "ActiveAccessPoint");
    let paths = ap_paths(conn, dev, &w);
    let mut best: HashMap<String, Ap> = HashMap::new();
    for path in paths {
        let Ok(props) = get_all(conn, path.as_str(), I_AP) else {
            continue;
        };
        let ssid = prop_ssid(&props, "Ssid");
        if ssid.is_empty() {
            continue;
        }
        let flags = prop_u32(&props, "Flags");
        let wpa = prop_u32(&props, "WpaFlags");
        let rsn = prop_u32(&props, "RsnFlags");
        let security = security_name(flags, wpa, rsn);
        let ap = Ap {
            saved: saved.contains(&ssid),
            signal: prop_strength(&props),
            active: !active.is_empty() && active != "/" && path.as_str() == active,
            bssid: prop_string(&props, "HwAddress"),
            ssid: ssid.clone(),
            security,
            frequency: prop_frequency(&props),
        };
        match best.get(&ssid) {
            Some(old) if !prefer_ap(&ap, old) => {}
            _ => {
                best.insert(ssid, ap);
            }
        }
    }
    let mut aps: Vec<Ap> = best.into_values().collect();
    sort_aps(&mut aps);
    Ok(aps)
}

fn prefer_ap(new: &Ap, old: &Ap) -> bool {
    match (new.active, old.active) {
        (true, false) => true,
        (false, true) => false,
        _ => new.signal > old.signal,
    }
}

fn ap_paths(conn: &Connection, dev: &str, props: &Props) -> Vec<OwnedObjectPath> {
    let from_prop = prop_paths(props, "AccessPoints");
    if !from_prop.is_empty() {
        return from_prop;
    }
    let Ok(proxy) = Proxy::new(conn, DEST, dev, I_WIFI) else {
        return Vec::new();
    };
    proxy.call("GetAllAccessPoints", &()).unwrap_or_default()
}

fn saved_meta(conn: &Connection) -> Result<(HashSet<String>, Option<String>), String> {
    let mut set = HashSet::new();
    let mut hot = None;
    for path in list_connections(conn)? {
        if let Some((ssid, id)) = connection_meta(conn, path.as_str()) {
            if !ssid.is_empty() && id != HOTSPOT_ID {
                set.insert(ssid);
            }
            if id == HOTSPOT_ID {
                hot = Some(path.to_string());
            }
        }
    }
    Ok((set, hot))
}

fn find_one_saved(conn: &Connection, ssid: &str) -> Result<Option<String>, String> {
    for path in list_connections(conn)? {
        if let Some((name, id)) = connection_meta(conn, path.as_str()) {
            if id == HOTSPOT_ID {
                continue;
            }
            if name == ssid {
                return Ok(Some(path.to_string()));
            }
        }
    }
    Ok(None)
}

fn find_hotspot(conn: &Connection) -> Result<Option<String>, String> {
    for path in list_connections(conn)? {
        if let Some((_, id)) = connection_meta(conn, path.as_str()) {
            if id == HOTSPOT_ID {
                return Ok(Some(path.to_string()));
            }
        }
    }
    Ok(None)
}

fn list_connections(conn: &Connection) -> Result<Vec<OwnedObjectPath>, String> {
    let proxy = Proxy::new(conn, DEST, SETTINGS, I_SETTINGS).map_err(net_err)?;
    proxy.call("ListConnections", &()).map_err(net_err)
}

fn connection_meta(conn: &Connection, path: &str) -> Option<(String, String)> {
    let proxy = Proxy::new(conn, DEST, path, I_CONN).ok()?;
    let settings: HashMap<String, HashMap<String, OwnedValue>> =
        proxy.call("GetSettings", &()).ok()?;
    let id = settings
        .get("connection")
        .and_then(|c| c.get("id"))
        .and_then(|v| try_owned::<String>(v))
        .unwrap_or_default();
    let ssid = settings
        .get("802-11-wireless")
        .and_then(|w| w.get("ssid"))
        .map(owned_ssid)
        .unwrap_or_default();
    if ssid.is_empty() && id.is_empty() {
        None
    } else {
        Some((ssid, id))
    }
}

fn active_connection_paths(conn: &Connection) -> Result<Vec<OwnedObjectPath>, String> {
    let props = get_all(conn, NM_ROOT, I_NM)?;
    Ok(prop_paths(&props, "ActiveConnections"))
}

fn profile_is_active(conn: &Connection, profile: &str) -> Result<bool, String> {
    for path in active_connection_paths(conn)? {
        let Ok(props) = get_all(conn, path.as_str(), I_ACTIVE) else {
            continue;
        };
        if prop_path(&props, "Connection") == profile {
            return Ok(true);
        }
    }
    Ok(false)
}

fn hotspot_is_active(conn: &Connection) -> Result<bool, String> {
    let Some(profile) = find_hotspot(conn)? else {
        return Ok(false);
    };
    profile_is_active(conn, &profile)
}

fn read_device_ipv4(conn: &Connection, dev: &str) -> String {
    let Ok(dev_props) = get_all(conn, dev, I_DEV) else {
        return String::new();
    };
    let path = prop_path(&dev_props, "Ip4Config");
    if path.is_empty() || path == "/" {
        return String::new();
    }
    let Ok(ip) = get_all(conn, &path, I_IP4) else {
        return String::new();
    };
    if let Some(v) = ip.get("AddressData") {
        let s = ipv4_from_address_data(v);
        if !s.is_empty() {
            return s;
        }
    }
    ip.get("Addresses")
        .map(ipv4_from_addresses)
        .unwrap_or_default()
}

fn ipv4_from_address_data(v: &OwnedValue) -> String {
    let Some(rows) = try_owned::<Vec<HashMap<String, OwnedValue>>>(v) else {
        return String::new();
    };
    let addrs: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let v = row.get("address")?;
            if let Some(s) = try_owned::<String>(v) {
                return Some(s);
            }
            try_owned::<Vec<u8>>(v).map(|b| String::from_utf8_lossy(&b).into_owned())
        })
        .collect();
    join_ipv4(&addrs)
}

fn ipv4_from_addresses(v: &OwnedValue) -> String {
    let Some(rows) = try_owned::<Vec<Vec<u32>>>(v) else {
        return String::new();
    };
    let addrs: Vec<String> = rows
        .iter()
        .filter_map(|r| r.first().copied())
        .map(format_nm_addr)
        .collect();
    join_ipv4(&addrs)
}

fn add_and_activate(
    conn: &Connection,
    dev: &str,
    ssid: &str,
    password: Option<&str>,
) -> Result<(), String> {
    let ssid_bytes = ssid.as_bytes().to_vec();
    let mut connection: HashMap<&str, Value<'_>> = HashMap::new();
    connection.insert("type", Value::from("802-11-wireless"));
    connection.insert("id", Value::from(ssid));
    connection.insert("autoconnect", Value::from(true));

    let mut wireless: HashMap<&str, Value<'_>> = HashMap::new();
    wireless.insert("ssid", Value::from(ssid_bytes));
    wireless.insert("mode", Value::from("infrastructure"));

    let sec = if let Some(pw) = password {
        wireless.insert("security", Value::from("802-11-wireless-security"));
        let mut sec: HashMap<&str, Value<'_>> = HashMap::new();
        sec.insert("key-mgmt", Value::from("wpa-psk"));
        sec.insert("psk", Value::from(pw));
        Some(sec)
    } else {
        None
    };

    let mut ipv4: HashMap<&str, Value<'_>> = HashMap::new();
    ipv4.insert("method", Value::from("auto"));
    let mut ipv6: HashMap<&str, Value<'_>> = HashMap::new();
    ipv6.insert("method", Value::from("auto"));

    let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
    settings.insert("connection", connection);
    settings.insert("802-11-wireless", wireless);
    settings.insert("ipv4", ipv4);
    settings.insert("ipv6", ipv6);
    if let Some(sec) = sec {
        settings.insert("802-11-wireless-security", sec);
    }

    let devp = ObjectPath::try_from(dev).map_err(net_err)?;
    let slash = ObjectPath::try_from("/").map_err(net_err)?;
    let proxy = Proxy::new(conn, DEST, NM_ROOT, I_NM).map_err(net_err)?;
    let _: OwnedObjectPath = proxy
        .call("AddAndActivateConnection", &(settings, &devp, &slash))
        .map_err(net_err)?;
    Ok(())
}

/// Словарь a{sa{sv}} точки доступа. Пароль только в `psk`.
fn hotspot_settings<'a>(
    ssid: &'a str,
    psk: &'a str,
) -> HashMap<&'a str, HashMap<&'a str, Value<'a>>> {
    let ssid_bytes = ssid.as_bytes().to_vec();
    let mut connection: HashMap<&'a str, Value<'a>> = HashMap::new();
    connection.insert("id", Value::from(HOTSPOT_ID));
    connection.insert("type", Value::from("802-11-wireless"));
    connection.insert("autoconnect", Value::from(false));

    let mut wireless: HashMap<&'a str, Value<'a>> = HashMap::new();
    wireless.insert("ssid", Value::from(ssid_bytes));
    wireless.insert("mode", Value::from("ap"));
    // NM цепляет раздел безопасности по этому имени. Сам ключ — только psk.
    wireless.insert("security", Value::from("802-11-wireless-security"));

    let mut sec: HashMap<&'a str, Value<'a>> = HashMap::new();
    sec.insert("key-mgmt", Value::from("wpa-psk"));
    sec.insert("psk", Value::from(psk));

    let mut ipv4: HashMap<&'a str, Value<'a>> = HashMap::new();
    ipv4.insert("method", Value::from("shared"));
    let mut ipv6: HashMap<&'a str, Value<'a>> = HashMap::new();
    ipv6.insert("method", Value::from("ignore"));

    let mut settings: HashMap<&'a str, HashMap<&'a str, Value<'a>>> = HashMap::new();
    settings.insert("connection", connection);
    settings.insert("802-11-wireless", wireless);
    settings.insert("802-11-wireless-security", sec);
    settings.insert("ipv4", ipv4);
    settings.insert("ipv6", ipv6);
    settings
}

fn get_all(conn: &Connection, path: &str, iface: &str) -> Result<Props, String> {
    let proxy = Proxy::new(conn, DEST, path, PROPS).map_err(net_err)?;
    proxy.call("GetAll", &(iface,)).map_err(net_err)
}

fn nmcli_fallback(err: String) -> NmSnapshot {
    if headless() {
        return NmSnapshot {
            error: err,
            ..NmSnapshot::default()
        };
    }
    match read_nmcli() {
        Ok(s) => s,
        Err(_) => NmSnapshot {
            error: err,
            ..NmSnapshot::default()
        },
    }
}

fn read_nmcli() -> Result<NmSnapshot, String> {
    if headless() {
        return Err(NO_NM.into());
    }
    let radio = nmcli_out(&["-t", "-f", "WIFI-HW,WIFI,WWAN-HW,WWAN", "radio"])?;
    let (wifi_enabled, wwan_enabled) = parse_nmcli_radio(&radio);
    // `--rescan no`: список без RequestScan. FREQ — «2412 MHz», если nmcli умеет колонку.
    let mut aps = match nmcli_wifi_list() {
        Ok(text) => parse_nmcli_wifi(&text),
        Err(_) => Vec::new(),
    };
    sort_aps(&mut aps);
    let ipv4 = nmcli_wifi_ipv4().unwrap_or_default();
    let hotspot = nmcli_out(&["-t", "-f", "NAME", "con", "show", "--active"])
        .map(|t| parse_nmcli_hotspot(&t))
        .unwrap_or(false);
    Ok(NmSnapshot {
        wifi_enabled,
        wwan_enabled,
        aps,
        ipv4,
        hotspot,
        error: String::new(),
    })
}

/// Сначала с FREQ. Старый nmcli без этой колонки — прежний набор полей, frequency 0.
fn nmcli_wifi_list() -> Result<String, String> {
    match nmcli_out(&[
        "-t",
        "-f",
        "IN-USE,SSID,SIGNAL,SECURITY,BSSID,FREQ",
        "dev",
        "wifi",
        "--rescan",
        "no",
    ]) {
        Ok(text) => Ok(text),
        Err(_) => nmcli_out(&[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL,SECURITY,BSSID",
            "dev",
            "wifi",
            "--rescan",
            "no",
        ]),
    }
}

fn nmcli_wifi_ipv4() -> Result<String, String> {
    let devs = nmcli_out(&["-t", "-f", "DEVICE,TYPE,STATE", "dev"])?;
    let name = parse_nmcli_wifi_dev(&devs);
    if name.is_empty() || headless() {
        return Ok(String::new());
    }
    let out = Command::new("nmcli")
        .args(["-g", "IP4.ADDRESS", "dev", "show", name.as_str()])
        .output()
        .map_err(|_| NO_NM.to_string())?;
    if !out.status.success() {
        return Ok(String::new());
    }
    Ok(parse_nmcli_ipv4(&String::from_utf8_lossy(&out.stdout)))
}

fn nmcli_out(args: &[&str]) -> Result<String, String> {
    if headless() {
        return Err(NO_NM.into());
    }
    let out = Command::new("nmcli")
        .args(args)
        .output()
        .map_err(|_| NO_NM.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(sanitize_net(err));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn headless() -> bool {
    std::env::var_os("N9_DUMP").is_some() || std::env::var_os("N9_DEMO").is_some()
}

fn redact_error(err: String, secret: Option<&str>) -> String {
    let mut err = err;
    if let Some(pw) = secret {
        if pw.chars().count() >= 4 && err.contains(pw) {
            err = err.replace(pw, "••••");
        }
    }
    sanitize_net(err)
}

fn net_err(e: impl std::fmt::Display) -> String {
    sanitize_net(e.to_string())
}

fn sanitize_net(s: String) -> String {
    if digit_run(&s) >= 8 {
        return "ошибка сети".into();
    }
    let low = s.to_ascii_lowercase();
    if low.contains("serviceunknown")
        || low.contains("namehasnoowner")
        || low.contains("noserver")
        || low.contains("disconnected")
    {
        return NO_NM.into();
    }
    if s.trim().is_empty() {
        return NO_NM.into();
    }
    if s.chars().count() > 160 {
        s.chars().take(160).collect()
    } else {
        s
    }
}

fn digit_run(s: &str) -> usize {
    let mut best = 0;
    let mut cur = 0;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn split_nmcli_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                cur.push(next);
            }
        } else if ch == ':' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

/// Privacy (бит 0x1) или ненулевые WpaFlags/RsnFlags → не открытая сеть.
fn security_name(flags: u32, wpa: u32, rsn: u32) -> String {
    const PSK: u32 = 0x100;
    const E8021X: u32 = 0x200;
    const SAE: u32 = 0x400;
    if rsn & SAE != 0 {
        if rsn & PSK != 0 || wpa & PSK != 0 {
            return "WPA2/WPA3".into();
        }
        return "WPA3".into();
    }
    if rsn & E8021X != 0 && rsn & PSK == 0 {
        return "WPA2-Enterprise".into();
    }
    if wpa & E8021X != 0 && rsn == 0 && wpa & PSK == 0 {
        return "WPA-Enterprise".into();
    }
    if rsn & PSK != 0 && wpa & PSK != 0 {
        return "WPA/WPA2".into();
    }
    if rsn != 0 {
        return "WPA2".into();
    }
    if wpa != 0 {
        return "WPA".into();
    }
    if flags & 0x1 != 0 {
        return "WEP".into();
    }
    String::new()
}

fn prop_string(props: &Props, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default()
}

fn prop_bool(props: &Props, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

fn prop_u32(props: &Props, key: &str) -> u32 {
    let Some(v) = props.get(key) else { return 0 };
    if let Some(n) = try_owned::<u32>(v) {
        return n;
    }
    if let Some(n) = try_owned::<i32>(v) {
        return n.max(0) as u32;
    }
    if let Some(n) = try_owned::<u8>(v) {
        return u32::from(n);
    }
    0
}

fn prop_frequency(props: &Props) -> u32 {
    let n = prop_u32(props, "Frequency");
    if n != 0 {
        return n;
    }
    props
        .get("Frequency")
        .and_then(|v| try_owned::<u16>(v))
        .map(u32::from)
        .unwrap_or(0)
}

fn prop_strength(props: &Props) -> u8 {
    let Some(v) = props.get("Strength") else {
        return 0;
    };
    if let Some(n) = try_owned::<u8>(v) {
        return n.min(100);
    }
    prop_u32(props, "Strength").min(100) as u8
}

fn prop_path(props: &Props, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| try_owned::<OwnedObjectPath>(v))
        .map(|p| p.to_string())
        .unwrap_or_default()
}

fn prop_paths(props: &Props, key: &str) -> Vec<OwnedObjectPath> {
    props
        .get(key)
        .and_then(|v| try_owned::<Vec<OwnedObjectPath>>(v))
        .unwrap_or_default()
}

fn prop_ssid(props: &Props, key: &str) -> String {
    let Some(v) = props.get(key) else {
        return String::new();
    };
    if let Some(b) = try_owned::<Vec<u8>>(v) {
        return ssid_text(&b);
    }
    prop_string(props, key)
}

fn owned_ssid(v: &OwnedValue) -> String {
    if let Some(b) = try_owned::<Vec<u8>>(v) {
        return ssid_text(&b);
    }
    try_owned::<String>(v).unwrap_or_default()
}

fn ssid_text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .rposition(|b| *b != 0)
        .map(|i| i + 1)
        .unwrap_or(0);
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn normalize_ipv4_token(raw: &str) -> Option<String> {
    let addr = raw.trim().split('/').next().unwrap_or("").trim();
    if is_ipv4_addr(addr) {
        Some(addr.to_string())
    } else {
        None
    }
}

fn is_ipv4_addr(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts.iter().all(|p| {
        !p.is_empty()
            && p.len() <= 3
            && p.chars().all(|c| c.is_ascii_digit())
            && p.parse::<u8>().is_ok()
    })
}

fn try_owned<T: TryFrom<OwnedValue>>(v: &OwnedValue) -> Option<T> {
    v.try_clone().ok().and_then(|o| T::try_from(o).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_active_escaped_bssid() {
        let aps = parse_nmcli_wifi("*:n9-home:86:WPA2:AA\\:BB\\:CC\\:DD\\:EE\\:FF\n");
        assert_eq!(aps.len(), 1);
        assert_eq!(aps[0].ssid, "n9-home");
        assert_eq!(aps[0].signal, 86);
        assert_eq!(aps[0].security, "WPA2");
        assert!(aps[0].active);
        assert_eq!(aps[0].bssid, "AA:BB:CC:DD:EE:FF");
        assert!(!aps[0].bssid.contains('\\'));
        assert!(!aps[0].saved);
        assert_eq!(aps[0].frequency, 0);
    }

    #[test]
    fn wifi_open_and_skip_empty_ssid() {
        let text = "\
:Guest:40::11\\:22\\:33\\:44\\:55\\:66
*::10:WPA2:00\\:11\\:22\\:33\\:44\\:55
 :Cafe:55:WPA2:AA\\:BB\\:CC\\:DD\\:EE\\:03
";
        let aps = parse_nmcli_wifi(text);
        assert_eq!(aps.len(), 2);
        assert_eq!(aps[0].ssid, "Guest");
        assert_eq!(aps[0].signal, 40);
        assert_eq!(aps[0].security, "");
        assert!(!aps[0].active);
        assert_eq!(aps[0].bssid, "11:22:33:44:55:66");
        assert_eq!(aps[1].ssid, "Cafe");
        assert_eq!(aps[1].security, "WPA2");
        assert!(!aps[1].active);
        assert_eq!(aps[0].frequency, 0);
        assert_eq!(aps[1].frequency, 0);
    }

    #[test]
    fn radio_second_and_fourth_fields() {
        assert_eq!(
            parse_nmcli_radio("enabled:enabled:enabled:disabled\n"),
            (true, false)
        );
        assert_eq!(
            parse_nmcli_radio("disabled:disabled:enabled:enabled"),
            (false, true)
        );
        assert_eq!(parse_nmcli_radio(""), (false, false));
        assert_eq!(parse_nmcli_radio("enabled"), (false, false));
    }

    #[test]
    fn security_open_privacy_and_wpa2() {
        assert_eq!(security_name(0, 0, 0), "");
        assert_eq!(security_name(1, 0, 0), "WEP");
        assert_eq!(security_name(0, 0, 0x100), "WPA2");
        assert_eq!(security_name(0, 0x100, 0), "WPA");
    }

    #[test]
    fn freq_field_and_labels() {
        let aps = parse_nmcli_wifi("*:n9-home:86:WPA2:AA\\:BB\\:CC\\:DD\\:EE\\:FF:5180 MHz\n");
        assert_eq!(aps.len(), 1);
        assert_eq!(aps[0].bssid, "AA:BB:CC:DD:EE:FF");
        assert_eq!(aps[0].frequency, 5180);
        assert_eq!(parse_freq_mhz("2412"), 2412);
        assert_eq!(parse_freq_mhz("  2462 MHz"), 2462);
        assert_eq!(parse_freq_mhz("--"), 0);
        assert_eq!(parse_freq_mhz(""), 0);
        assert_eq!(parse_freq_mhz("MHz"), 0);
    }

    #[test]
    fn ipv4_parse_and_nm_order() {
        assert_eq!(format_nm_addr(0xC0A8_0114), "192.168.1.20");
        assert_eq!(format_nm_addr(0x0A00_0001), "10.0.0.1");
        assert_eq!(
            parse_nmcli_ipv4("192.168.1.20/24\n10.0.0.2/8\n"),
            "192.168.1.20, 10.0.0.2"
        );
        assert_eq!(
            parse_nmcli_ipv4("IP4.ADDRESS[1]:192.168.8.5/24"),
            "192.168.8.5"
        );
        assert_eq!(parse_nmcli_ipv4("fe80::1/64"), "");
        assert_eq!(parse_nmcli_ipv4(""), "");
        assert_eq!(
            join_ipv4(&[
                "192.168.1.2/24".into(),
                "nope".into(),
                "10.1.1.1".into(),
                "192.168.1.2".into()
            ]),
            "192.168.1.2, 10.1.1.1"
        );
        assert_eq!(
            parse_nmcli_wifi_dev("eth0:ethernet:connected\nwlan0:wifi:connected\n"),
            "wlan0"
        );
        assert_eq!(parse_nmcli_wifi_dev("wlan0:wifi:disconnected\n"), "wlan0");
        assert_eq!(parse_nmcli_wifi_dev("p2p0:wifi-p2p:connected\n"), "");
        assert!(parse_nmcli_hotspot("N9 Hotspot:802-11-wireless:wlan0\n"));
        assert!(!parse_nmcli_hotspot("n9-home:802-11-wireless:wlan0\n"));
        assert!(!parse_nmcli_hotspot(""));
    }

    #[test]
    fn redact_cuts_password() {
        let pw = "secret-pass-xyz";
        let err = redact_error(format!("fail {pw} tail"), Some(pw));
        assert!(!err.contains(pw));
        assert!(err.contains("••••"));
        assert!(err.contains("fail"));
        assert!(err.contains("tail"));
        let short = redact_error("fail ab".into(), Some("ab"));
        assert_eq!(short, "fail ab");
    }

    #[test]
    fn short_hotspot_psk_never_needs_bus() {
        let c = NmClient {
            conn: None,
            skipped: false,
        };
        let r = c.start_hotspot("n9-hotspot", "1234567");
        match r {
            Ok(()) => assert!(!crate::nav::mutations_allowed()),
            Err(e) => {
                assert_eq!(e, "Пароль короче 8 символов");
                assert!(!e.contains("1234567"));
            }
        }
    }

    #[test]
    fn skipped_snapshot_is_empty() {
        let c = NmClient::offline();
        let s = c.snapshot();
        assert!(s.aps.is_empty());
        assert!(s.ipv4.is_empty());
        assert!(!s.hotspot);
        assert!(!s.wifi_enabled);
        assert!(!s.wwan_enabled);
        assert!(s.error.is_empty());
        assert!(!c.hotspot_active());
    }

    #[test]
    fn missing_bus_hotspot_error_hides_psk() {
        if !crate::nav::mutations_allowed() {
            return;
        }
        let c = NmClient {
            conn: None,
            skipped: false,
        };
        let pw = "secret-pass-xyz";
        let err = c.start_hotspot("n9-hotspot", pw).unwrap_err();
        assert!(!err.contains(pw));
        assert_eq!(err, NO_NM);
    }
}
