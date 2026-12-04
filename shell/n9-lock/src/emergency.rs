//! Экстренный вызов с экрана блокировки. Unlock не вызывается — его здесь нет.
//! Модем не Enable/Disable, power-state не трогаем, SMS не шлём.

use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const MM: &str = "org.freedesktop.ModemManager1";
const MM_PATH: &str = "/org/freedesktop/ModemManager1";
const VOICE: &str = "org.freedesktop.ModemManager1.Modem.Voice";
const CALL: &str = "org.freedesktop.ModemManager1.Call";
/// MMCallState::Terminated. Любое другое (или непрочитанное) состояние — звонок ещё жив.
const CALL_TERMINATED: i32 = 7;

type IfaceProps = HashMap<String, OwnedValue>;
type Ifaces = HashMap<String, IfaceProps>;
type Managed = HashMap<OwnedObjectPath, Ifaces>;

/// Цифры длиной 2..=4, иначе "112".
pub fn sanitize_emergency(raw: Option<&str>) -> String {
    match raw {
        Some(s) if (2..=4).contains(&s.chars().count()) && s.chars().all(|c| c.is_ascii_digit()) => s.to_string(),
        _ => "112".into(),
    }
}

/// N9_EMERGENCY_NUMBER, если цифры и длина 2..=4, иначе "112".
pub fn emergency_number() -> String {
    let raw = std::env::var("N9_EMERGENCY_NUMBER").ok();
    sanitize_emergency(raw.as_deref())
}

/// Словарь CreateCall: ключ `number` -> строка номера. Чистая функция.
pub fn call_properties(number: &str) -> Vec<(&'static str, String)> {
    vec![("number", number.to_string())]
}

/// Системная шина ModemManager: GetManagedObjects, Voice.CreateCall(a{sv}), затем Call.Start().
/// Если уже есть незавершённый звонок (ListCalls не пуст и состояние не Terminated) — второй не создаём, Ok.
/// Ошибку возвращает строкой. Не паникует.
pub fn place_emergency() -> Result<(), String> {
    let number = emergency_number();
    let conn = Connection::system().map_err(|e| e.to_string())?;
    let root = Proxy::new(&conn, MM, MM_PATH, "org.freedesktop.DBus.ObjectManager").map_err(|e| e.to_string())?;
    let objects: Managed = root.call("GetManagedObjects", &()).map_err(|e| format!("GetManagedObjects: {e}"))?;
    let modem = objects
        .iter()
        .find(|(_, ifaces)| ifaces.contains_key(VOICE))
        .map(|(path, _)| path.clone())
        .ok_or_else(|| "нет модема с интерфейсом Voice".to_string())?;

    let voice = Proxy::new(&conn, MM, modem.as_str(), VOICE).map_err(|e| format!("Voice: {e}"))?;
    let calls: Vec<OwnedObjectPath> = voice.call("ListCalls", &()).map_err(|e| format!("ListCalls: {e}"))?;
    if has_live_call(&conn, &calls)? {
        return Ok(());
    }

    let mut props: HashMap<&str, OwnedValue> = HashMap::new();
    for (k, v) in call_properties(&number) {
        // a{sv}: OwnedValue сериализуется как вариант, внутри — строка номера.
        let ov = zbus::zvariant::Value::from(v).try_to_owned().map_err(|e| format!("CreateCall: {e}"))?;
        props.insert(k, ov);
    }
    let path: OwnedObjectPath = voice.call("CreateCall", &(props,)).map_err(|e| format!("CreateCall: {e}"))?;
    let call = Proxy::new(&conn, MM, path.as_str(), CALL).map_err(|e| format!("Call: {e}"))?;
    call.call_method("Start", &()).map_err(|e| format!("Start: {e}"))?;
    Ok(())
}

/// true — создавать второй звонок нельзя. Пустой список — false.
/// Состояние не прочиталось: считаем звонок живым, чтобы не плодить вызовы.
fn has_live_call(conn: &Connection, paths: &[OwnedObjectPath]) -> Result<bool, String> {
    for path in paths {
        let call = Proxy::new(conn, MM, path.as_str(), CALL).map_err(|e| format!("Call {}: {e}", path.as_str()))?;
        match call.get_property::<i32>("State") {
            Ok(state) if state == CALL_TERMINATED => {}
            _ => return Ok(true),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_emergency_number() {
        assert_eq!(sanitize_emergency(None), "112");
        assert_eq!(sanitize_emergency(Some("112")), "112");
        assert_eq!(sanitize_emergency(Some("911")), "911");
        assert_eq!(sanitize_emergency(Some("12a")), "112");
        assert_eq!(sanitize_emergency(Some("12345")), "112");
        assert_eq!(sanitize_emergency(Some("1")), "112");
        assert_eq!(sanitize_emergency(Some("12")), "12");
    }

    #[test]
    fn call_properties_number() {
        let p = call_properties("112");
        assert!(p.iter().any(|(k, v)| *k == "number" && v == "112"));
    }
}
