//! BlueZ: состояние и управление за счёт ObjectManager (весь снимок одним вызовом).
use crate::dbusutil::*;
use crate::status::{BtDevice, BtStatus};
use std::collections::HashMap;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, Value};

pub const DEST: &str = "org.bluez";
const I_ADAPTER: &str = "org.bluez.Adapter1";
const I_DEVICE: &str = "org.bluez.Device1";

type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

fn managed(c: &Connection) -> Result<Managed> {
    let m = c.call_method(Some(DEST), "/", Some("org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &())?;
    Ok(m.body().deserialize::<Managed>()?)
}

fn adapter_path(m: &Managed) -> Option<String> {
    let mut v: Vec<_> = m.iter().filter(|(_, i)| i.contains_key(I_ADAPTER)).map(|(p, _)| p.to_string()).collect();
    v.sort();
    v.into_iter().next()
}

pub fn read(c: &Connection) -> BtStatus {
    let Ok(m) = managed(c) else { return BtStatus::default() };
    let mut s = BtStatus::default();
    if let Some(ap) = adapter_path(&m) {
        if let Some(a) = m.iter().find(|(p, _)| p.as_str() == ap).and_then(|(_, i)| i.get(I_ADAPTER)) {
            s.present = true;
            s.powered = p(a, "Powered").unwrap_or(false);
            s.discovering = p(a, "Discovering").unwrap_or(false);
        }
    }
    let mut names = vec![];
    for (_, ifs) in m.iter() {
        if let Some(d) = ifs.get(I_DEVICE) {
            if p::<bool>(d, "Connected").unwrap_or(false) {
                s.connected_count += 1;
                let n = p_str(d, "Alias");
                names.push(if n.is_empty() { p_str(d, "Address") } else { n });
            }
        }
    }
    names.sort();
    s.connected_name = names.into_iter().next().unwrap_or_default();
    s
}

fn adapter(c: &Connection) -> Result<String> {
    adapter_path(&managed(c)?).ok_or_else(|| Error::Failure("нет адаптера Bluetooth".into()))
}

pub fn set_powered(c: &Connection, on: bool) -> Result<()> {
    let a = adapter(c)?;
    set_prop(c, DEST, &a, I_ADAPTER, "Powered", Value::from(on))
}

pub fn set_discovery(c: &Connection, on: bool) -> Result<()> {
    let a = adapter(c)?;
    c.call_method(Some(DEST), a.as_str(), Some(I_ADAPTER), if on { "StartDiscovery" } else { "StopDiscovery" }, &())?;
    Ok(())
}

/// Известные и найденные устройства: подключённые, спаренные, затем по RSSI.
pub fn devices(c: &Connection) -> Result<Vec<BtDevice>> {
    let m = managed(c)?;
    let mut v = vec![];
    for (path, ifs) in m.iter() {
        let Some(d) = ifs.get(I_DEVICE) else { continue };
        let address = p_str(d, "Address");
        let alias = p_str(d, "Alias");
        v.push(BtDevice {
            path: path.to_string(),
            name: if alias.is_empty() { address.clone() } else { alias },
            address,
            paired: p(d, "Paired").unwrap_or(false),
            connected: p(d, "Connected").unwrap_or(false),
            trusted: p(d, "Trusted").unwrap_or(false),
            rssi: p::<i16>(d, "RSSI"),
            icon: p_str(d, "Icon"),
        });
    }
    v.sort_by(|a, b| {
        b.connected.cmp(&a.connected).then(b.paired.cmp(&a.paired)).then(b.rssi.unwrap_or(-200).cmp(&a.rssi.unwrap_or(-200))).then(a.name.cmp(&b.name))
    });
    Ok(v)
}

/// Путь устройства по адресу `AA:BB:..` или по готовому пути.
fn dev_path(c: &Connection, addr: &str) -> Result<String> {
    if addr.starts_with('/') {
        return Ok(addr.to_string());
    }
    let a = adapter(c)?;
    Ok(format!("{}/dev_{}", a, addr.replace(':', "_").to_uppercase()))
}

fn dev_call(c: &Connection, addr: &str, method: &str) -> Result<()> {
    let d = dev_path(c, addr)?;
    c.call_method(Some(DEST), d.as_str(), Some(I_DEVICE), method, &())?;
    Ok(())
}

/// Блокирует до конца спаривания (нужен зарегистрированный агент для PIN; «Just Works» — без него).
pub fn pair(c: &Connection, addr: &str) -> Result<()> {
    dev_call(c, addr, "Pair")?;
    let d = dev_path(c, addr)?;
    let _ = set_prop(c, DEST, &d, I_DEVICE, "Trusted", Value::from(true));
    Ok(())
}
pub fn connect(c: &Connection, addr: &str) -> Result<()> {
    dev_call(c, addr, "Connect")
}
pub fn disconnect(c: &Connection, addr: &str) -> Result<()> {
    dev_call(c, addr, "Disconnect")
}
/// Забыть устройство (удалить спаривание).
pub fn remove(c: &Connection, addr: &str) -> Result<()> {
    let a = adapter(c)?;
    let d = dev_path(c, addr)?;
    let op = zbus::zvariant::ObjectPath::try_from(d.as_str())?;
    c.call_method(Some(DEST), a.as_str(), Some(I_ADAPTER), "RemoveDevice", &(op,))?;
    Ok(())
}
