//! Общие помощники для D-Bus: GetAll/Set одним вызовом, типизированные геттеры.
use std::collections::HashMap;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Structure, Value};

pub type Error = zbus::Error;
pub type Result<T> = std::result::Result<T, Error>;
pub type Props = HashMap<String, OwnedValue>;

pub const PROPS: &str = "org.freedesktop.DBus.Properties";

/// Потолок ожидания ответа на вызов метода. Без него зависшая на старте служба
/// (UPower 05.12: оболочка ждала GetAll вечно и не рисовала ни кадра) вешала вызывающего навсегда.
pub const METHOD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Системная шина с потолком ожидания ответа METHOD_TIMEOUT.
pub fn system() -> Result<Connection> {
    zbus::blocking::connection::Builder::system()?.method_timeout(METHOD_TIMEOUT).build()
}

/// Сессионная шина с потолком ожидания ответа METHOD_TIMEOUT.
pub fn session() -> Result<Connection> {
    zbus::blocking::connection::Builder::session()?.method_timeout(METHOD_TIMEOUT).build()
}

/// Все свойства интерфейса за один вызов.
pub fn get_all(c: &Connection, dest: &str, path: &str, iface: &str) -> Result<Props> {
    let m = c.call_method(Some(dest), path, Some(PROPS), "GetAll", &(iface,))?;
    Ok(m.body().deserialize::<Props>()?)
}

pub fn set_prop(c: &Connection, dest: &str, path: &str, iface: &str, name: &str, v: Value<'_>) -> Result<()> {
    c.call_method(Some(dest), path, Some(PROPS), "Set", &(iface, name, v))?;
    Ok(())
}

/// Типизированное значение свойства.
pub fn p<T: TryFrom<OwnedValue>>(m: &Props, k: &str) -> Option<T> {
    m.get(k)?.try_clone().ok()?.try_into().ok()
}

pub fn p_str(m: &Props, k: &str) -> String {
    p::<String>(m, k).unwrap_or_default()
}

pub fn p_bytes_str(m: &Props, k: &str) -> String {
    match p::<Vec<u8>>(m, k) {
        Some(b) => String::from_utf8_lossy(&b).into_owned(),
        None => String::new(),
    }
}

/// Кортеж `(u, b)` (ModemManager SignalQuality).
pub fn p_u32_bool(m: &Props, k: &str) -> Option<(u32, bool)> {
    let v = m.get(k)?.try_clone().ok()?;
    let s = Structure::try_from(v).ok()?;
    let f = s.fields();
    Some((f.first()?.downcast_ref::<u32>().ok()?, f.get(1)?.downcast_ref::<bool>().ok()?))
}

pub fn is_path_none(s: &str) -> bool {
    s.is_empty() || s == "/"
}
