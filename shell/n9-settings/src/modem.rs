//! ModemManager — только чтение снимка (ObjectManager, GetModems, GetAll).
//! Мобильные данные, роуминг и APN пишутся в NetworkManager.
//! IMEI, IMSI и ICCID попадают в снимок только маской; сырые значения не логируются.

use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const DEST: &str = "org.freedesktop.ModemManager1";
const ROOT: &str = "/org/freedesktop/ModemManager1";
const OBJ_MGR: &str = "org.freedesktop.DBus.ObjectManager";
const I_MM: &str = "org.freedesktop.ModemManager1";
const I_MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const I_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
const I_BEARER: &str = "org.freedesktop.ModemManager1.Bearer";
const I_SIM: &str = "org.freedesktop.ModemManager1.Sim";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const NO_MM: &str = "Нет связи с модемом";

const NM_DEST: &str = "org.freedesktop.NetworkManager";
const NM_ROOT: &str = "/org/freedesktop/NetworkManager";
const NM_SETTINGS: &str = "/org/freedesktop/NetworkManager/Settings";
const I_NM: &str = "org.freedesktop.NetworkManager";
const I_NM_DEV: &str = "org.freedesktop.NetworkManager.Device";
const I_NM_SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const I_NM_CONN: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const I_NM_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_DEV_MODEM: u32 = 8;
const NO_NM: &str = "Нет связи с NetworkManager";
const MM_STATE_LOCKED: i32 = 2;

type Props = HashMap<String, OwnedValue>;
type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apn {
    pub name: String,
    pub apn: String,
    pub ip_type: String,
}

#[derive(Clone, Debug)]
pub struct ModemSnapshot {
    pub present: bool,
    pub operator_name: String,
    /// Заполняет страница из WWAN NetworkManager. Клиент оставляет false.
    pub data_enabled: bool,
    pub access_tech: String,
    pub registration: String,
    pub apns: Vec<Apn>,
    pub imei_masked: String,
    /// 0..=100, свойство SignalQuality модема.
    pub signal_percent: u8,
    pub sim_present: bool,
    pub iccid_masked: String,
    pub imsi_masked: String,
    /// Регистрация в роуминге (не тумблер NM home-only).
    pub roaming: bool,
    pub sim_state: String,
    pub sim_operator: String,
    pub error: String,
}

impl Default for ModemSnapshot {
    fn default() -> Self {
        Self {
            present: false,
            operator_name: String::new(),
            data_enabled: false,
            access_tech: String::new(),
            registration: String::new(),
            apns: Vec::new(),
            imei_masked: String::new(),
            signal_percent: 0,
            sim_present: false,
            iccid_masked: String::new(),
            imsi_masked: String::new(),
            roaming: false,
            sim_state: String::new(),
            sim_operator: String::new(),
            error: String::new(),
        }
    }
}

/// Профиль gsm в NetworkManager. Пароль сюда не кладётся.
#[derive(Clone, Debug)]
pub struct GsmProfile {
    pub path: String,
    pub id: String,
    pub apn: String,
    pub username: String,
    pub ip_type: String,
    pub home_only: bool,
    pub active: bool,
}

/// Снимок WWAN и gsm-профилей. Ошибка чтения — строка, не паника.
#[derive(Clone, Debug)]
pub struct MobileRadio {
    pub wwan_enabled: bool,
    pub roaming: bool,
    pub profiles: Vec<GsmProfile>,
    pub error: String,
}

impl Default for MobileRadio {
    fn default() -> Self {
        Self {
            wwan_enabled: false,
            roaming: false,
            profiles: Vec::new(),
            error: String::new(),
        }
    }
}

/// Поля формы APN. Пароль в Debug не печатается.
pub struct ApnWrite {
    pub path: String,
    pub id: String,
    pub apn: String,
    pub username: String,
    pub password: String,
    pub ip_type: String,
    pub home_only: bool,
}

impl std::fmt::Debug for ApnWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApnWrite")
            .field("path", &self.path)
            .field("id", &self.id)
            .field("apn", &self.apn)
            .field("username", &self.username)
            .field("password", &"••••")
            .field("ip_type", &self.ip_type)
            .field("home_only", &self.home_only)
            .finish()
    }
}

impl Drop for ApnWrite {
    fn drop(&mut self) {
        wipe(&mut self.password);
    }
}

/// Последние 4 цифры, остальное «•». Меньше 8 или больше 17 цифр → «недоступно».
pub fn mask_imei(raw: &str) -> String {
    mask_digits(raw, 8, 17)
}

/// ICCID и IMSI: как IMEI (хвост 4), но длина 8..=22. Мало или слишком много цифр → «недоступно».
pub fn mask_iccid(raw: &str) -> String {
    mask_digits(raw, 8, 22)
}

fn mask_digits(raw: &str, min: usize, max: usize) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    let n = digits.len();
    if n < min || n > max {
        return "недоступно".into();
    }
    let mut out = String::with_capacity(n);
    for _ in 0..(n - 4) {
        out.push('•');
    }
    out.push_str(&digits[n - 4..]);
    out
}

/// Полоска 0..=4. 72% → 3.
pub fn signal_bars(percent: u8) -> u8 {
    match percent.min(100) {
        0 => 0,
        1..=24 => 1,
        25..=49 => 2,
        50..=74 => 3,
        _ => 4,
    }
}

/// `home-only` true = только домашняя сеть. Роуминг данных включён ⇒ home-only false.
pub fn roaming_from_home_only(home_only: bool) -> bool {
    !home_only
}

/// Разбор `home-only` из строки (`true`/`yes`/`1`) или строки keyfile `gsm.home-only : false`.
pub fn parse_home_only(text: &str) -> Option<bool> {
    let trimmed = text.trim();
    if !trimmed.contains('\n') && !trimmed.contains(':') && !trimmed.contains('=') {
        return parse_bool_token(trimmed);
    }
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = if let Some(pair) = split_kv(line) {
            pair
        } else if let Some((k, v)) = line.split_once('=') {
            (k.trim().to_string(), v.trim().to_string())
        } else {
            continue;
        };
        let kl = k.to_ascii_lowercase();
        if kl == "home-only" || kl.ends_with(".home-only") || kl.ends_with("home_only") {
            return parse_bool_token(&v);
        }
    }
    None
}

/// Демо-снимок: оператор N9, LTE, сигнал 72%, SIM готова, ICCID маской.
pub fn demo_snapshot() -> ModemSnapshot {
    ModemSnapshot {
        present: true,
        operator_name: "N9".into(),
        data_enabled: true,
        access_tech: "LTE".into(),
        registration: "зарегистрирован".into(),
        apns: vec![Apn {
            name: "internet".into(),
            apn: "internet".into(),
            ip_type: "ipv4v6".into(),
        }],
        imei_masked: mask_imei("123456789012345"),
        signal_percent: 72,
        sim_present: true,
        iccid_masked: mask_iccid("8900000000000001234"),
        imsi_masked: mask_iccid("250000000000123"),
        roaming: false,
        sim_state: "Готова".into(),
        sim_operator: "N9".into(),
        error: String::new(),
    }
}

/// Ключ `mmcli -K`. IMEI маскируется сразу и в снимок сырым не кладётся.
pub fn parse_mmcli_keyfile(text: &str) -> ModemSnapshot {
    let mut snap = ModemSnapshot::default();
    let mut pending_ip = String::new();
    let mut saw = false;
    for line in text.lines() {
        let Some((key, value)) = split_kv(line) else {
            continue;
        };
        let kl = key.to_ascii_lowercase();
        if kl.starts_with("modem.") || kl.starts_with("sim.") {
            saw = true;
        }
        if is_secret_key(&kl) {
            let mut raw = value;
            wipe(&mut raw);
            continue;
        }
        if kl.contains("equipment-identifier") || (kl.contains("imei") && !kl.contains("imsi")) {
            saw = true;
            let mut raw = value;
            snap.imei_masked = mask_imei(&raw);
            wipe(&mut raw);
            continue;
        }
        if kl.contains("imsi") {
            let mut raw = value;
            snap.imsi_masked = mask_iccid(&raw);
            wipe(&mut raw);
            continue;
        }
        if kl.contains("iccid") || kl.contains("sim-identifier") {
            let mut raw = value;
            snap.iccid_masked = mask_iccid(&raw);
            wipe(&mut raw);
            continue;
        }
        if kl.contains("signal-quality") && !kl.contains("recent") && !kl.contains("length") {
            if let Some(n) = parse_percent(&value) {
                snap.signal_percent = n;
            }
            continue;
        }
        if kl.ends_with(".sim") || kl.ends_with("sim-path") {
            snap.sim_present = path_present(&value);
            continue;
        }
        if kl.contains("operator-name") {
            if kl.contains("sim") {
                snap.sim_operator = value;
            } else {
                snap.operator_name = value;
            }
            saw = true;
        } else if kl.contains("access-technolog") && !kl.contains("length") {
            if let Some(tech) = tech_from_text(&value) {
                if tech_rank(&tech) >= tech_rank(&snap.access_tech) {
                    snap.access_tech = tech;
                }
                saw = true;
            }
        } else if kl.contains("registration-state") || kl.contains("registration_state") {
            snap.registration = reg_from_text(&value);
            snap.roaming = snap.registration == "роуминг";
            saw = true;
        } else if is_ip_key(&kl) {
            let pretty = ip_from_text(&value);
            if let Some(last) = snap.apns.last_mut() {
                if last.ip_type.is_empty() {
                    last.ip_type = pretty;
                }
            } else {
                pending_ip = pretty;
            }
        } else if is_apn_key(&kl) {
            let apn = value.trim().to_string();
            if apn.is_empty() || apn.starts_with('/') {
                continue;
            }
            if snap.apns.iter().any(|a| a.apn == apn) {
                continue;
            }
            snap.apns.push(Apn {
                name: apn.clone(),
                apn,
                ip_type: std::mem::take(&mut pending_ip),
            });
            saw = true;
        }
    }
    snap.present = saw;
    snap.data_enabled = false;
    if snap.present {
        if snap.imei_masked.is_empty() {
            snap.imei_masked = "недоступно".into();
        }
        if snap.iccid_masked.is_empty() {
            snap.iccid_masked = "недоступно".into();
        }
        if snap.imsi_masked.is_empty() {
            snap.imsi_masked = "недоступно".into();
        }
        if snap.sim_state.is_empty() {
            snap.sim_state = if snap.sim_present {
                "Готова".into()
            } else {
                "Нет SIM".into()
            };
        }
    }
    snap
}

/// Только маска. При `N9_DUMP` / `N9_DEMO` шина не открывается.
/// Ошибка с ≥8 цифрами подряд подменяется и не логируется.
pub fn current_imei_masked() -> String {
    if headless() {
        return "недоступно".into();
    }
    match read_imei_raw() {
        Ok(mut raw) => {
            let masked = mask_imei(&raw);
            wipe(&mut raw);
            masked
        }
        Err(e) => {
            if digit_run(&e) >= 8 {
                "ошибка модема".into()
            } else {
                "недоступно".into()
            }
        }
    }
}

pub struct ModemClient {
    conn: Option<Connection>,
    skipped: bool,
}

impl ModemClient {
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

    pub fn snapshot(&self) -> ModemSnapshot {
        if self.skipped {
            return ModemSnapshot::default();
        }
        let Some(conn) = self.conn.as_ref() else {
            return bus_down();
        };
        match read_bus(conn) {
            Ok(s) => s,
            Err(e) => ModemSnapshot {
                error: sanitize_modem(e),
                ..bus_down()
            },
        }
    }
}

fn bus_down() -> ModemSnapshot {
    ModemSnapshot {
        present: false,
        imei_masked: "недоступно".into(),
        iccid_masked: "недоступно".into(),
        imsi_masked: "недоступно".into(),
        sim_state: "Нет SIM".into(),
        error: NO_MM.into(),
        ..ModemSnapshot::default()
    }
}

fn read_bus(conn: &Connection) -> Result<ModemSnapshot, String> {
    let mut objects = managed(conn)?;
    let mut parts = from_managed(&mut objects);
    if parts.snap.present {
        enrich_sim(
            conn,
            &mut objects,
            &mut parts.snap,
            &parts.sim_path,
            parts.modem_state,
        );
    }
    Ok(parts.snap)
}

fn read_imei_raw() -> Result<String, String> {
    let conn = Connection::system().map_err(|_| "недоступно".to_string())?;
    let mut objects = managed(&conn)?;
    let path = first_modem(&objects).ok_or_else(|| "недоступно".to_string())?;
    let ifaces = objects
        .get_mut(&path)
        .ok_or_else(|| "недоступно".to_string())?;
    let props = ifaces
        .get_mut(I_MODEM)
        .ok_or_else(|| "недоступно".to_string())?;
    let v = props
        .remove("EquipmentIdentifier")
        .ok_or_else(|| "недоступно".to_string())?;
    let raw = {
        let cloned = v.try_clone().map_err(|_| "недоступно".to_string())?;
        drop(v);
        String::try_from(cloned).map_err(|_| "недоступно".to_string())?
    };
    Ok(raw)
}

fn managed(conn: &Connection) -> Result<Managed, String> {
    let proxy = Proxy::new(conn, DEST, ROOT, OBJ_MGR).map_err(|_| NO_MM.to_string())?;
    match proxy.call("GetManagedObjects", &()) {
        Ok(v) => Ok(v),
        Err(_) => modems_as_managed(conn),
    }
}

fn modems_as_managed(conn: &Connection) -> Result<Managed, String> {
    let proxy = Proxy::new(conn, DEST, ROOT, I_MM).map_err(|_| NO_MM.to_string())?;
    let paths: Vec<OwnedObjectPath> = proxy
        .call("GetModems", &())
        .map_err(|_| NO_MM.to_string())?;
    let mut objects: Managed = HashMap::new();
    for path in paths {
        let mut ifaces = HashMap::new();
        if let Ok(props) = get_all(conn, path.as_str(), I_MODEM) {
            ifaces.insert(I_MODEM.to_string(), props);
        }
        if let Ok(props) = get_all(conn, path.as_str(), I_3GPP) {
            ifaces.insert(I_3GPP.to_string(), props);
        }
        objects.insert(path, ifaces);
    }
    Ok(objects)
}

struct ModemParts {
    snap: ModemSnapshot,
    sim_path: String,
    modem_state: Option<i32>,
}

fn from_managed(objects: &mut Managed) -> ModemParts {
    let Some(path) = first_modem(objects) else {
        return ModemParts {
            snap: ModemSnapshot {
                present: false,
                imei_masked: "недоступно".into(),
                iccid_masked: "недоступно".into(),
                imsi_masked: "недоступно".into(),
                sim_state: "Нет SIM".into(),
                error: String::new(),
                ..ModemSnapshot::default()
            },
            sim_path: String::new(),
            modem_state: None,
        };
    };
    let mut snap = ModemSnapshot {
        present: true,
        data_enabled: false,
        imei_masked: "недоступно".into(),
        iccid_masked: "недоступно".into(),
        imsi_masked: "недоступно".into(),
        ..ModemSnapshot::default()
    };
    let mut bearer_paths: Vec<String> = Vec::new();
    let mut sim_path = String::new();
    let mut modem_state = None;
    if let Some(ifaces) = objects.get_mut(&path) {
        if let Some(md) = ifaces.get_mut(I_MODEM) {
            snap.imei_masked = take_imei(md);
            snap.access_tech = tech_name(prop_u32(md, "AccessTechnologies")).to_string();
            snap.signal_percent = signal_percent(md);
            bearer_paths = prop_paths(md, "Bearers");
            sim_path = prop_obj(md, "Sim");
            modem_state = prop_state(md);
            let op = prop_string(md, "OperatorName");
            if !op.is_empty() {
                snap.operator_name = op;
            }
            if md.contains_key("RegistrationState") {
                snap.registration = reg_from_u32(prop_u32(md, "RegistrationState"));
            }
        }
        if let Some(g) = ifaces.get(I_3GPP) {
            let op = prop_string(g, "OperatorName");
            if !op.is_empty() {
                snap.operator_name = op;
            }
            if g.contains_key("RegistrationState") {
                snap.registration = reg_from_u32(prop_u32(g, "RegistrationState"));
            }
            if let Some(apn) = apn_from_props(g, "InitialEpsBearerSettings") {
                push_apn(&mut snap.apns, apn);
            }
        }
    }
    snap.roaming = snap.registration == "роуминг";
    for (bpath, ifaces) in objects.iter() {
        let Some(bearer) = ifaces.get(I_BEARER) else {
            continue;
        };
        if !bearer_paths.is_empty() && !bearer_paths.iter().any(|p| p == bpath.as_str()) {
            continue;
        }
        if let Some(apn) = apn_from_props(bearer, "Properties") {
            push_apn(&mut snap.apns, apn);
        }
    }
    ModemParts {
        snap,
        sim_path,
        modem_state,
    }
}

fn enrich_sim(
    conn: &Connection,
    objects: &mut Managed,
    snap: &mut ModemSnapshot,
    sim_path: &str,
    modem_state: Option<i32>,
) {
    if !path_present(sim_path) {
        snap.sim_present = false;
        snap.sim_state = "Нет SIM".into();
        snap.iccid_masked = "недоступно".into();
        snap.imsi_masked = "недоступно".into();
        return;
    }
    snap.sim_present = true;
    snap.sim_state = if modem_state == Some(MM_STATE_LOCKED) {
        "Заблокирована".into()
    } else {
        "Готова".into()
    };
    let Some(mut props) = take_sim_props(conn, objects, sim_path) else {
        if snap.error.is_empty() {
            snap.error = "Не удалось прочитать SIM".into();
        }
        return;
    };
    snap.iccid_masked = take_masked(&mut props, &["SimIdentifier", "Iccid"], mask_iccid);
    snap.imsi_masked = take_masked(&mut props, &["Imsi"], mask_iccid);
    let op = prop_string(&props, "OperatorName");
    if !op.is_empty() {
        snap.sim_operator = op;
    }
    if snap.operator_name.is_empty() && !snap.sim_operator.is_empty() {
        snap.operator_name = snap.sim_operator.clone();
    }
}

fn take_sim_props(conn: &Connection, objects: &mut Managed, path: &str) -> Option<Props> {
    let key = objects.keys().find(|p| p.as_str() == path).cloned();
    if let Some(k) = key {
        if let Some(ifaces) = objects.get_mut(&k) {
            if let Some(sim) = ifaces.remove(I_SIM) {
                return Some(sim);
            }
        }
    }
    get_all(conn, path, I_SIM).ok()
}

fn take_masked(props: &mut Props, keys: &[&str], mask: fn(&str) -> String) -> String {
    let mut result = "недоступно".to_string();
    for k in keys {
        let Some(v) = props.remove(*k) else { continue };
        let mut raw = try_owned::<String>(&v).unwrap_or_default();
        drop(v);
        let masked = mask(&raw);
        wipe(&mut raw);
        if result == "недоступно" && masked != "недоступно" {
            result = masked;
        }
    }
    result
}

fn first_modem(objects: &Managed) -> Option<OwnedObjectPath> {
    let mut paths: Vec<OwnedObjectPath> = objects
        .iter()
        .filter(|(_, ifaces)| ifaces.contains_key(I_MODEM))
        .map(|(p, _)| p.clone())
        .collect();
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    paths.into_iter().next()
}

fn take_imei(props: &mut Props) -> String {
    let Some(v) = props.remove("EquipmentIdentifier") else {
        return "недоступно".into();
    };
    let mut raw = try_owned::<String>(&v).unwrap_or_default();
    drop(v);
    let masked = mask_imei(&raw);
    wipe(&mut raw);
    masked
}

fn push_apn(list: &mut Vec<Apn>, apn: Apn) {
    if apn.apn.is_empty() {
        return;
    }
    if let Some(old) = list.iter_mut().find(|a| a.apn == apn.apn) {
        if old.ip_type.is_empty() {
            old.ip_type = apn.ip_type;
        }
        if old.name.is_empty() {
            old.name = apn.name;
        }
        return;
    }
    list.push(apn);
}

fn apn_from_props(props: &Props, key: &str) -> Option<Apn> {
    let dict = prop_dict(props, key)?;
    let apn = dict_string(&dict, "apn");
    if apn.is_empty() {
        return None;
    }
    let ip = dict_ip(&dict);
    Some(Apn {
        name: apn.clone(),
        apn,
        ip_type: ip,
    })
}

fn dict_string(dict: &HashMap<String, OwnedValue>, key: &str) -> String {
    dict.get(key)
        .and_then(|v| try_owned::<String>(v))
        .unwrap_or_default()
}

fn dict_ip(dict: &HashMap<String, OwnedValue>) -> String {
    let Some(v) = dict.get("ip-type").or_else(|| dict.get("ip_type")) else {
        return String::new();
    };
    if let Some(n) = try_owned::<u32>(v) {
        return ip_family(n);
    }
    if let Some(n) = try_owned::<i32>(v) {
        return ip_family(n.max(0) as u32);
    }
    try_owned::<String>(v).unwrap_or_default()
}

fn ip_family(n: u32) -> String {
    match n {
        1 => "ipv4".into(),
        2 => "ipv6".into(),
        3 | 4 => "ipv4v6".into(),
        _ => String::new(),
    }
}

fn get_all(conn: &Connection, path: &str, iface: &str) -> Result<Props, String> {
    let proxy = Proxy::new(conn, DEST, path, PROPS).map_err(|_| NO_MM.to_string())?;
    proxy
        .call("GetAll", &(iface,))
        .map_err(|_| NO_MM.to_string())
}

fn prop_string(props: &Props, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| try_owned::<String>(v))
        .unwrap_or_default()
}

fn prop_bool(props: &Props, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| try_owned::<bool>(v))
        .unwrap_or(false)
}

fn prop_obj(props: &Props, key: &str) -> String {
    if let Some(p) = props.get(key).and_then(|v| try_owned::<OwnedObjectPath>(v)) {
        return p.to_string();
    }
    prop_string(props, key)
}

fn prop_state(props: &Props) -> Option<i32> {
    let v = props.get("State")?;
    if let Some(n) = try_owned::<i32>(v) {
        return Some(n);
    }
    try_owned::<u32>(v).map(|n| n as i32)
}

fn signal_percent(props: &Props) -> u8 {
    let Some(v) = props.get("SignalQuality") else {
        return 0;
    };
    if let Some((q, _)) = try_owned::<(u32, bool)>(v) {
        return q.min(100) as u8;
    }
    if let Some(q) = try_owned::<u32>(v) {
        return q.min(100) as u8;
    }
    if let Some(q) = try_owned::<u8>(v) {
        return q.min(100);
    }
    0
}

fn prop_u32(props: &Props, key: &str) -> u32 {
    let Some(v) = props.get(key) else { return 0 };
    if let Some(n) = try_owned::<u32>(v) {
        return n;
    }
    if let Some(n) = try_owned::<i32>(v) {
        return n.max(0) as u32;
    }
    0
}

fn prop_paths(props: &Props, key: &str) -> Vec<String> {
    props
        .get(key)
        .and_then(|v| try_owned::<Vec<OwnedObjectPath>>(v))
        .map(|v| v.into_iter().map(|p| p.to_string()).collect())
        .unwrap_or_default()
}

fn prop_dict(props: &Props, key: &str) -> Option<HashMap<String, OwnedValue>> {
    let v = props.get(key)?;
    try_owned::<HashMap<String, OwnedValue>>(v)
}

fn try_owned<T: TryFrom<OwnedValue>>(v: &OwnedValue) -> Option<T> {
    v.try_clone().ok().and_then(|o| T::try_from(o).ok())
}

fn tech_name(mask: u32) -> &'static str {
    if mask & 0x8000 != 0 {
        "5G"
    } else if mask & (0x4000 | 0x10000 | 0x20000) != 0 {
        "LTE"
    } else if mask & (0x20 | 0x40 | 0x80 | 0x100 | 0x200 | 0x800 | 0x1000 | 0x2000) != 0 {
        "3G"
    } else if mask & (0x2 | 0x4 | 0x8 | 0x10 | 0x400) != 0 {
        "2G"
    } else {
        ""
    }
}

fn tech_from_text(v: &str) -> Option<String> {
    let t = v.trim();
    if t.is_empty() {
        return None;
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        let n: u32 = t.parse().ok()?;
        let name = tech_name(n);
        if name.is_empty() {
            None
        } else {
            Some(name.to_string())
        }
    } else {
        Some(pretty_tech(t))
    }
}

fn pretty_tech(v: &str) -> String {
    match v.trim().to_ascii_lowercase().as_str() {
        "lte" | "lte-cat-m" | "lte-nb-iot" => "LTE".into(),
        "5gnr" | "nr5g" | "5g" | "nr" => "5G".into(),
        "umts" => "UMTS".into(),
        "hspa" | "hsdpa" | "hsupa" | "hspa+" | "hspa-plus" => "HSPA".into(),
        "gsm" | "gprs" | "edge" | "gsm-compact" => "2G".into(),
        other => other.to_string(),
    }
}

fn tech_rank(s: &str) -> u8 {
    match s {
        "5G" => 4,
        "LTE" => 3,
        "UMTS" | "HSPA" | "3G" => 2,
        "GSM" | "2G" => 1,
        _ => 0,
    }
}

fn reg_from_u32(v: u32) -> String {
    match v {
        1 | 6 | 9 => "зарегистрирован".into(),
        5 | 7 | 10 => "роуминг".into(),
        2 => "поиск".into(),
        3 => "отказано".into(),
        0 => "нет регистрации".into(),
        4 => "неизвестно".into(),
        8 => "только экстренные вызовы".into(),
        11 => "ограничено".into(),
        _ => String::new(),
    }
}

fn reg_from_text(v: &str) -> String {
    match v.trim().to_ascii_lowercase().as_str() {
        "home"
        | "home-sms"
        | "home-csfb"
        | "home-csfb-not-preferred"
        | "registered"
        | "1"
        | "6"
        | "9" => "зарегистрирован".into(),
        "roaming"
        | "roaming-sms"
        | "roaming-csfb"
        | "roaming-csfb-not-preferred"
        | "5"
        | "7"
        | "10" => "роуминг".into(),
        "searching" | "2" => "поиск".into(),
        "denied" | "3" => "отказано".into(),
        "idle" | "0" => "нет регистрации".into(),
        "unknown" | "4" => "неизвестно".into(),
        "emergency" | "emergency-only" | "8" => "только экстренные вызовы".into(),
        "attached-rlos" | "11" => "ограничено".into(),
        other if other.is_empty() => String::new(),
        other => other.to_string(),
    }
}

fn ip_from_text(v: &str) -> String {
    let t = v.trim();
    if let Ok(n) = t.parse::<u32>() {
        let name = ip_family(n);
        if !name.is_empty() {
            return name;
        }
    }
    t.to_string()
}

fn is_ip_key(kl: &str) -> bool {
    kl.contains("ip-type") || kl.contains("ip_type") || kl.ends_with("iptype")
}

fn is_apn_key(kl: &str) -> bool {
    kl.contains("apn") && !kl.contains("length")
}

fn is_secret_key(kl: &str) -> bool {
    kl.contains("password")
        || kl.contains("psk")
        || kl.contains(".pin")
        || kl.contains("-pin")
        || kl.ends_with("pin")
}

fn split_kv(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (k, v) = line.split_once(':')?;
    Some((k.trim().to_string(), v.trim().to_string()))
}

fn wipe(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    for b in &mut bytes {
        *b = 0;
    }
}

fn headless() -> bool {
    std::env::var_os("N9_DUMP").is_some() || std::env::var_os("N9_DEMO").is_some()
}

fn sanitize_modem(s: String) -> String {
    if digit_run(&s) >= 8 {
        "ошибка модема".into()
    } else if s.trim().is_empty() {
        NO_MM.into()
    } else if s.chars().count() > 160 {
        s.chars().take(160).collect()
    } else {
        s
    }
}

fn sanitize_nm(s: String) -> String {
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

fn nm_err(e: impl std::fmt::Display) -> String {
    sanitize_nm(e.to_string())
}

fn path_present(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty() && t != "/" && t != "--" && !t.eq_ignore_ascii_case("none")
}

fn parse_percent(v: &str) -> Option<u8> {
    let t = v.trim().trim_end_matches('%');
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    t.parse::<u32>().ok().map(|n| n.min(100) as u8)
}

fn parse_bool_token(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn normalize_ip(ip: &str) -> &'static str {
    match ip.trim().to_ascii_lowercase().as_str() {
        "ipv4" | "4" | "ip4" => "ipv4",
        "ipv6" | "6" | "ip6" => "ipv6",
        _ => "ipv4v6",
    }
}

/// Вырезает пароль из текста ошибки NM, затем режет длинные цифровые хвосты.
pub fn redact_apn_error(err: String, secret: &str) -> String {
    let err = if !secret.is_empty()
        && err.contains(secret)
        && (secret.chars().count() >= 4 || err == secret)
    {
        err.replace(secret, "••••")
    } else {
        err
    };
    sanitize_nm(err)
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

/// `org.freedesktop.NetworkManager` WwanEnabled через Properties.Set.
/// Модем при этом не включается и не сбрасывается.
pub fn set_wwan(on: bool) -> Result<(), String> {
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    let conn = Connection::system().map_err(|_| NO_NM.to_string())?;
    let proxy = Proxy::new(&conn, NM_DEST, NM_ROOT, PROPS).map_err(nm_err)?;
    let value = Value::from(on);
    let _: () = proxy
        .call("Set", &(I_NM, "WwanEnabled", value))
        .map_err(nm_err)?;
    Ok(())
}

/// home-only = !on у текущего gsm-профиля. Update без повторной активации, если профиль уже активен.
/// Если профиль не активен и WWAN включён — ActivateConnection этого профиля.
pub fn set_roaming(on: bool) -> Result<(), String> {
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    let conn = Connection::system().map_err(|_| NO_NM.to_string())?;
    let profiles = list_gsm(&conn)?;
    if profiles.is_empty() {
        return Err("Нет точки доступа".into());
    }
    let idx = profiles.iter().position(|p| p.active).unwrap_or(0);
    let path = profiles[idx].path.clone();
    update_home_only(&conn, &path, !on)?;
    let wwan = read_wwan(&conn).unwrap_or(false);
    if wwan && activation_allowed(&conn, &path) {
        activate_gsm(&conn, &path)?;
    }
    Ok(())
}

/// Найти gsm-соединение (путь или id) и Update, иначе AddConnection. Пустой APN — ошибка, шина не открывается.
pub fn upsert_apn(draft: &ApnWrite) -> Result<(), String> {
    let apn = draft.apn.trim();
    if apn.is_empty() {
        return Err("Укажите APN".into());
    }
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    let conn = Connection::system().map_err(|_| NO_NM.to_string())?;
    upsert_apn_bus(&conn, draft, apn).map_err(|e| redact_apn_error(e, &draft.password))
}

/// Чтение WWAN и gsm-профилей. При N9_DUMP / N9_DEMO шина не открывается.
pub fn read_mobile_radio() -> MobileRadio {
    if !crate::nav::mutations_allowed() {
        return MobileRadio::default();
    }
    let conn = match Connection::system() {
        Ok(c) => c,
        Err(_) => {
            return MobileRadio {
                error: NO_NM.into(),
                ..MobileRadio::default()
            }
        }
    };
    let wwan = match read_wwan(&conn) {
        Ok(v) => v,
        Err(e) => {
            return MobileRadio {
                error: e,
                ..MobileRadio::default()
            }
        }
    };
    match list_gsm(&conn) {
        Ok(profiles) => {
            let roaming = profiles
                .iter()
                .find(|p| p.active)
                .or_else(|| profiles.first())
                .map(|p| roaming_from_home_only(p.home_only))
                .unwrap_or(false);
            MobileRadio {
                wwan_enabled: wwan,
                roaming,
                profiles,
                error: String::new(),
            }
        }
        Err(e) => MobileRadio {
            wwan_enabled: wwan,
            roaming: false,
            profiles: Vec::new(),
            error: e,
        },
    }
}

fn read_wwan(conn: &Connection) -> Result<bool, String> {
    let props = nm_props(conn, NM_ROOT, I_NM)?;
    Ok(prop_bool(&props, "WwanEnabled"))
}

fn upsert_apn_bus(conn: &Connection, draft: &ApnWrite, apn: &str) -> Result<(), String> {
    let profiles = list_gsm(conn)?;
    let id_trim = draft.id.trim();
    let existing = profiles
        .iter()
        .find(|p| !draft.path.is_empty() && p.path == draft.path)
        .or_else(|| {
            profiles
                .iter()
                .find(|p| !id_trim.is_empty() && p.id == id_trim)
        })
        .map(|p| p.path.clone());
    let id = if id_trim.is_empty() {
        apn.to_string()
    } else {
        id_trim.to_string()
    };
    if let Some(path) = existing {
        update_gsm(conn, &path, &id, apn, draft)
    } else {
        add_gsm(conn, &id, apn, draft)
    }
}

fn update_gsm(
    conn: &Connection,
    path: &str,
    id: &str,
    apn: &str,
    draft: &ApnWrite,
) -> Result<(), String> {
    let mut settings = get_settings(conn, path)?;
    let id_v = ov_str(id)?;
    let type_v = ov_str("gsm")?;
    let apn_v = ov_str(apn)?;
    let user_v = ov_str(draft.username.trim())?;
    let pass_v = if draft.password.is_empty() {
        None
    } else {
        Some(ov_str(&draft.password)?)
    };
    {
        let conn_map = settings.entry("connection".to_string()).or_default();
        conn_map.insert("id".into(), id_v);
        conn_map.insert("type".into(), type_v);
        conn_map.insert("autoconnect".into(), ov_bool(true));
    }
    {
        let gsm = settings.entry("gsm".to_string()).or_default();
        gsm.insert("apn".into(), apn_v);
        gsm.insert("home-only".into(), ov_bool(draft.home_only));
        gsm.insert("username".into(), user_v);
        if let Some(pw) = pass_v {
            gsm.insert("password".into(), pw);
            gsm.insert("password-flags".into(), ov_u32(0));
        }
    }
    apply_ip_methods(&mut settings, &draft.ip_type)?;
    put_settings(conn, path, &settings, &draft.password)
}

fn update_home_only(conn: &Connection, path: &str, home_only: bool) -> Result<(), String> {
    let mut settings = get_settings(conn, path)?;
    settings
        .entry("gsm".to_string())
        .or_default()
        .insert("home-only".into(), ov_bool(home_only));
    put_settings(conn, path, &settings, "")
}

fn add_gsm(conn: &Connection, id: &str, apn: &str, draft: &ApnWrite) -> Result<(), String> {
    let mut connection: HashMap<&str, Value<'_>> = HashMap::new();
    connection.insert("id", Value::from(id));
    connection.insert("type", Value::from("gsm"));
    connection.insert("autoconnect", Value::from(true));

    let mut gsm: HashMap<&str, Value<'_>> = HashMap::new();
    gsm.insert("apn", Value::from(apn));
    gsm.insert("home-only", Value::from(draft.home_only));
    let user = draft.username.trim();
    if !user.is_empty() {
        gsm.insert("username", Value::from(user));
    }
    if !draft.password.is_empty() {
        gsm.insert("password", Value::from(draft.password.as_str()));
        gsm.insert("password-flags", Value::from(0u32));
    }

    let (v4, v6) = ip_methods(&draft.ip_type);
    let mut ipv4: HashMap<&str, Value<'_>> = HashMap::new();
    ipv4.insert("method", Value::from(v4));
    let mut ipv6: HashMap<&str, Value<'_>> = HashMap::new();
    ipv6.insert("method", Value::from(v6));

    let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
    settings.insert("connection", connection);
    settings.insert("gsm", gsm);
    settings.insert("ipv4", ipv4);
    settings.insert("ipv6", ipv6);

    let proxy = Proxy::new(conn, NM_DEST, NM_SETTINGS, I_NM_SETTINGS).map_err(nm_err)?;
    let _: OwnedObjectPath = proxy
        .call("AddConnection", &(settings,))
        .map_err(|e| redact_apn_error(e.to_string(), &draft.password))?;
    Ok(())
}

fn apply_ip_methods(
    settings: &mut HashMap<String, HashMap<String, OwnedValue>>,
    ip: &str,
) -> Result<(), String> {
    let (v4, v6) = ip_methods(ip);
    let m4 = ov_str(v4)?;
    let m6 = ov_str(v6)?;
    settings
        .entry("ipv4".into())
        .or_default()
        .insert("method".into(), m4);
    settings
        .entry("ipv6".into())
        .or_default()
        .insert("method".into(), m6);
    Ok(())
}

fn ip_methods(ip: &str) -> (&'static str, &'static str) {
    match normalize_ip(ip) {
        "ipv4" => ("auto", "disabled"),
        "ipv6" => ("disabled", "auto"),
        _ => ("auto", "auto"),
    }
}

fn put_settings(
    conn: &Connection,
    path: &str,
    settings: &HashMap<String, HashMap<String, OwnedValue>>,
    secret: &str,
) -> Result<(), String> {
    let proxy = Proxy::new(conn, NM_DEST, path, I_NM_CONN).map_err(nm_err)?;
    let _: () = proxy
        .call("Update", &(settings,))
        .map_err(|e| redact_apn_error(e.to_string(), secret))?;
    Ok(())
}

fn get_settings(
    conn: &Connection,
    path: &str,
) -> Result<HashMap<String, HashMap<String, OwnedValue>>, String> {
    let proxy = Proxy::new(conn, NM_DEST, path, I_NM_CONN).map_err(nm_err)?;
    proxy.call("GetSettings", &()).map_err(nm_err)
}

fn list_gsm(conn: &Connection) -> Result<Vec<GsmProfile>, String> {
    let paths = list_connection_paths(conn)?;
    let active = active_settings_paths(conn).unwrap_or_default();
    let mut out = Vec::new();
    for path in paths {
        let Ok(settings) = get_settings(conn, path.as_str()) else {
            continue;
        };
        let Some(conn_s) = settings.get("connection") else {
            continue;
        };
        if ov_as_string(conn_s, "type") != "gsm" {
            continue;
        }
        let id = ov_as_string(conn_s, "id");
        let (apn, username, home_only) = gsm_fields(settings.get("gsm"));
        let path_s = path.to_string();
        out.push(GsmProfile {
            active: active.iter().any(|p| p == &path_s),
            ip_type: ip_type_of(&settings),
            path: path_s,
            id,
            apn,
            username,
            home_only,
        });
    }
    out.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then(a.id.cmp(&b.id))
            .then(a.apn.cmp(&b.apn))
    });
    Ok(out)
}

fn gsm_fields(gsm: Option<&HashMap<String, OwnedValue>>) -> (String, String, bool) {
    let Some(g) = gsm else {
        return (String::new(), String::new(), false);
    };
    let apn = ov_as_string(g, "apn");
    let username = ov_as_string(g, "username");
    let home_only = g
        .get("home-only")
        .and_then(|v| try_owned::<bool>(v))
        .unwrap_or(false);
    (apn, username, home_only)
}

fn ov_as_string(map: &HashMap<String, OwnedValue>, key: &str) -> String {
    if key == "password" || key.contains("secret") || key == "pin" {
        return String::new();
    }
    map.get(key)
        .and_then(|v| try_owned::<String>(v))
        .unwrap_or_default()
}

fn ip_type_of(settings: &HashMap<String, HashMap<String, OwnedValue>>) -> String {
    let method = |family: &str| {
        settings
            .get(family)
            .and_then(|m| m.get("method"))
            .and_then(|v| try_owned::<String>(v))
            .unwrap_or_default()
    };
    match (method("ipv4") == "auto", method("ipv6") == "auto") {
        (true, false) => "ipv4".into(),
        (false, true) => "ipv6".into(),
        _ => "ipv4v6".into(),
    }
}

fn list_connection_paths(conn: &Connection) -> Result<Vec<OwnedObjectPath>, String> {
    let proxy = Proxy::new(conn, NM_DEST, NM_SETTINGS, I_NM_SETTINGS).map_err(nm_err)?;
    proxy.call("ListConnections", &()).map_err(nm_err)
}

fn active_settings_paths(conn: &Connection) -> Result<Vec<String>, String> {
    let root = nm_props(conn, NM_ROOT, I_NM)?;
    let paths = prop_paths(&root, "ActiveConnections");
    let mut out = Vec::new();
    for path in paths {
        let props = nm_props(conn, &path, I_NM_ACTIVE)?;
        let cp = prop_obj(&props, "Connection");
        if path_present(&cp) {
            out.push(cp);
        }
    }
    Ok(out)
}

/// Активировать только если точно известно, что этот профиль сейчас не активен.
fn activation_allowed(conn: &Connection, path: &str) -> bool {
    match active_settings_paths(conn) {
        Ok(list) => !list.iter().any(|p| p == path),
        Err(_) => false,
    }
}

fn activate_gsm(conn: &Connection, settings_path: &str) -> Result<(), String> {
    let dev = nm_modem_device(conn)?;
    let proxy = Proxy::new(conn, NM_DEST, NM_ROOT, I_NM).map_err(nm_err)?;
    let cp = ObjectPath::try_from(settings_path).map_err(nm_err)?;
    let dp = ObjectPath::try_from(dev.as_str()).map_err(nm_err)?;
    let slash = ObjectPath::try_from("/").map_err(nm_err)?;
    let _: OwnedObjectPath = proxy
        .call("ActivateConnection", &(cp, dp, slash))
        .map_err(nm_err)?;
    Ok(())
}

fn nm_modem_device(conn: &Connection) -> Result<String, String> {
    let proxy = Proxy::new(conn, NM_DEST, NM_ROOT, I_NM).map_err(nm_err)?;
    let devs: Vec<OwnedObjectPath> = proxy.call("GetDevices", &()).map_err(nm_err)?;
    for d in &devs {
        let Ok(props) = nm_props(conn, d.as_str(), I_NM_DEV) else {
            continue;
        };
        if prop_u32(&props, "DeviceType") == NM_DEV_MODEM {
            return Ok(d.to_string());
        }
    }
    Err("Нет устройства модема".into())
}

fn nm_props(conn: &Connection, path: &str, iface: &str) -> Result<Props, String> {
    let proxy = Proxy::new(conn, NM_DEST, path, PROPS).map_err(nm_err)?;
    proxy.call("GetAll", &(iface,)).map_err(nm_err)
}

fn ov_str(s: &str) -> Result<OwnedValue, String> {
    let v = Value::from(s.to_owned());
    OwnedValue::try_from(v).map_err(|_| "ошибка сети".to_string())
}

fn ov_bool(v: bool) -> OwnedValue {
    OwnedValue::from(v)
}

fn ov_u32(v: u32) -> OwnedValue {
    OwnedValue::from(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_standard_and_bounds() {
        assert_eq!(mask_imei("123456789012345"), "•••••••••••2345");
        assert_eq!(mask_imei("123"), "недоступно");
        assert_eq!(mask_imei("1234567"), "недоступно");
        assert_eq!(mask_imei("12345678"), "••••5678");
        assert_eq!(mask_imei("12345678901234567"), "•••••••••••••4567");
        assert_eq!(mask_imei("123456789012345678"), "недоступно");
        assert_eq!(mask_imei("35 123456 789012 3"), "•••••••••••0123");
    }

    #[test]
    fn parse_keyfile_masks_imei_and_reads_apn() {
        let raw = "123456789012345";
        let text = "\
modem.generic.equipment-identifier : 123456789012345
modem.generic.sim-pin : 00000000
modem.3gpp.operator-name : N9
modem.generic.access-technologies.value[1] : lte
modem.3gpp.registration-state : home
modem.3gpp.eps.initial-bearer.settings.apn : internet
modem.3gpp.eps.initial-bearer.settings.ip-type : ipv4v6
";
        let s = parse_mmcli_keyfile(text);
        assert!(s.present);
        assert!(s.imei_masked.contains('•'));
        assert_ne!(s.imei_masked, raw);
        assert_eq!(s.imei_masked, "•••••••••••2345");
        assert_eq!(s.operator_name, "N9");
        assert_eq!(s.access_tech, "LTE");
        assert_eq!(s.registration, "зарегистрирован");
        assert_eq!(s.apns.len(), 1);
        assert_eq!(s.apns[0].apn, "internet");
        assert_eq!(s.apns[0].ip_type, "ipv4v6");
        assert!(!s.data_enabled);
        let dumped = format!("{s:?}");
        assert!(!dumped.contains(raw));
        assert!(!dumped.contains("00000000"));
    }

    #[test]
    fn mask_iccid_tail_and_short() {
        let raw = "8900000000000001234";
        assert_eq!(mask_iccid(raw), format!("{}1234", "•".repeat(15)));
        assert!(!mask_iccid(raw).contains("8900"));
        assert_eq!(mask_iccid("8900 0000 0000 0001 234"), mask_iccid(raw));
        assert_eq!(mask_iccid("1234567"), "недоступно");
        assert_eq!(mask_iccid("12345678"), "••••5678");
        assert_eq!(mask_iccid(&"1".repeat(23)), "недоступно");
        assert_eq!(
            mask_iccid("250000000000123"),
            format!("{}0123", "•".repeat(11))
        );
    }

    #[test]
    fn parse_home_only_and_roaming() {
        assert_eq!(parse_home_only("true"), Some(true));
        assert_eq!(parse_home_only("no"), Some(false));
        assert_eq!(parse_home_only("gsm.home-only : true"), Some(true));
        assert_eq!(parse_home_only("home-only=false"), Some(false));
        assert_eq!(parse_home_only("maybe"), None);
        assert!(!roaming_from_home_only(true));
        assert!(roaming_from_home_only(false));
        let text = "\
connection.type : gsm
gsm.home-only : yes
gsm.apn : internet
";
        assert_eq!(parse_home_only(text), Some(true));
    }

    #[test]
    fn upsert_rejects_empty_apn() {
        let draft = ApnWrite {
            path: String::new(),
            id: "x".into(),
            apn: " \t".into(),
            username: String::new(),
            password: "secret-pass".into(),
            ip_type: "ipv4".into(),
            home_only: true,
        };
        let err = upsert_apn(&draft).unwrap_err();
        assert_eq!(err, "Укажите APN");
        assert!(!err.contains("secret-pass"));
        assert!(!format!("{draft:?}").contains("secret-pass"));
    }

    #[test]
    fn redact_strips_password() {
        let e = redact_apn_error("failed secret-pass now".into(), "secret-pass");
        assert!(!e.contains("secret-pass"));
        assert!(e.contains('•'));
    }

    #[test]
    fn keyfile_masks_iccid_signal_and_roaming() {
        let iccid = "8900000000000001234";
        let imsi = "250000000000123";
        let text = format!(
            "\
modem.generic.equipment-identifier : 123456789012345
modem.generic.signal-quality.value : 72
modem.generic.signal-quality.recent : yes
modem.generic.sim : /org/freedesktop/ModemManager1/SIM/0
modem.generic.access-technologies.value[1] : umts
modem.3gpp.registration-state : roaming
modem.3gpp.operator-name : N9
sim.properties.iccid : {iccid}
sim.properties.imsi : {imsi}
sim.properties.operator-name : N9
"
        );
        let s = parse_mmcli_keyfile(&text);
        assert!(s.present);
        assert!(s.sim_present);
        assert_eq!(s.signal_percent, 72);
        assert_eq!(signal_bars(s.signal_percent), 3);
        assert_eq!(s.access_tech, "UMTS");
        assert_eq!(s.registration, "роуминг");
        assert!(s.roaming);
        assert_eq!(s.sim_state, "Готова");
        assert_eq!(s.sim_operator, "N9");
        assert!(s.iccid_masked.ends_with("1234"));
        assert!(s.iccid_masked.contains('•'));
        assert!(s.imsi_masked.ends_with("0123"));
        let dumped = format!("{s:?}");
        assert!(!dumped.contains(iccid));
        assert!(!dumped.contains(imsi));
    }

    #[test]
    fn demo_snapshot_matches_mobile_screen() {
        let s = demo_snapshot();
        assert_eq!(s.operator_name, "N9");
        assert_eq!(s.access_tech, "LTE");
        assert_eq!(s.registration, "зарегистрирован");
        assert_eq!(s.signal_percent, 72);
        assert!(s.sim_present);
        assert_eq!(s.sim_state, "Готова");
        assert!(s.data_enabled);
        assert!(!s.roaming);
        assert_eq!(s.apns[0].apn, "internet");
        assert_eq!(s.apns[0].ip_type, "ipv4v6");
        assert!(s.iccid_masked.contains('•'));
        assert!(!s.iccid_masked.contains("8900"));
        assert_eq!(s.imei_masked, mask_imei("123456789012345"));
    }
}
