//! ModemManager: только состояние (оператор, сигнал, технология, SIM, данные). Звонки/SMS — n9-dialer/n9-sms.
//! Никаких вызовов, меняющих состояние модема.
use crate::dbusutil::*;
use crate::status::{ModemStatus, SimState};
use std::collections::HashMap;
use zbus::blocking::Connection;
use zbus::zvariant::OwnedObjectPath;

pub const DEST: &str = "org.freedesktop.ModemManager1";
const ROOT: &str = "/org/freedesktop/ModemManager1";
const I_MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const I_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";

type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// Старшая технология из битовой маски MMModemAccessTechnology.
pub fn tech_name(mask: u32) -> &'static str {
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

pub fn read(c: &Connection) -> ModemStatus {
    let Ok(m) = c.call_method(Some(DEST), ROOT, Some("org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &()) else {
        return ModemStatus::default();
    };
    let Ok(objs) = m.body().deserialize::<Managed>() else { return ModemStatus::default() };
    let mut keys: Vec<_> = objs.keys().filter(|k| objs[*k].contains_key(I_MODEM)).collect();
    keys.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    let Some(k) = keys.first() else { return ModemStatus::default() };
    let ifs = &objs[*k];
    let md = &ifs[I_MODEM];
    let state: i32 = p(md, "State").unwrap_or(0);
        let sim_path = p::<OwnedObjectPath>(md, "Sim").map(|o| o.to_string()).unwrap_or_default();
    let mut s = ModemStatus {
        present: true,
        state,
        signal: p_u32_bool(md, "SignalQuality").map(|x| x.0.min(100) as u8).unwrap_or(0),
        tech: tech_name(p::<u32>(md, "AccessTechnologies").unwrap_or(0)).to_string(),
        sim: if is_path_none(&sim_path) {
            SimState::Absent
        } else if state == 2 {
            SimState::Locked
        } else {
            SimState::Ready
        },
        data_connected: state == 11,
        ..Default::default()
    };
    if let Some(g) = ifs.get(I_3GPP) {
        s.operator = p_str(g, "OperatorName");
        let reg: u32 = p(g, "RegistrationState").unwrap_or(0);
        // 1 home, 5 roaming (+ SMS‑only/CSFB варианты 7,9 считаем зарегистрированными)
        s.registered = matches!(reg, 1 | 5 | 7 | 9);
        s.roaming = reg == 5 || reg == 9;
    }
    s
}
