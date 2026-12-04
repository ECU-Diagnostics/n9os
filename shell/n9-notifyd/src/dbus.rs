//! D-Bus-слой: org.freedesktop.Notifications 1.2 и org.n9.Notifications1.
use crate::store::{NotifyIn, RawImage, Shared, R_CLOSED};
use std::collections::HashMap;
use std::sync::Arc;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{fdo, interface};

pub const FDO_PATH: &str = "/org/freedesktop/Notifications";
pub const FDO_IFACE: &str = "org.freedesktop.Notifications";
pub const N9_PATH: &str = "/org/n9/Notifications";
pub const N9_IFACE: &str = "org.n9.Notifications1";

/// Ровно те возможности, которые сервер реально даёт. Не заявляем body-hyperlinks,
/// body-images и action-icons: ссылки и картинки в теле не рисуем, только вычищаем в текст.
/// В конце — расширения оболочки (группы и хинты вибро), порядок spec-имён не меняется.
const CAPABILITIES: &[&str] =
    &["body", "body-markup", "actions", "persistence", "icon-static", "sound", "x-n9-groups", "x-n9-vibrate"];

/// Сырые байты image-data больше этого или сторона больше 4096 не сохраняем:
/// иначе клиент может раздуть память демона.
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_SIDE: i32 = 4096;

/// Порядок как в спецификации: актуальный hint, затем устаревшие алиасы.
const IMAGE_KEYS: [&str; 3] = ["image-data", "image_data", "icon_data"];

pub struct Fdo(pub Arc<Shared>);
pub struct N9(pub Arc<Shared>);

fn server_info() -> (String, String, String, String) {
    ("n9-notifyd".into(), "N9OS".into(), env!("CARGO_PKG_VERSION").into(), "1.2".into())
}

fn hint_str(h: &HashMap<String, OwnedValue>, k: &str) -> String {
    h.get(k).and_then(|v| <&str>::try_from(&**v).ok()).unwrap_or("").to_string()
}

fn hint_str_alt(h: &HashMap<String, OwnedValue>, primary: &str, legacy: &str) -> String {
    let s = hint_str(h, primary);
    if s.is_empty() { hint_str(h, legacy) } else { s }
}

fn hint_bool(h: &HashMap<String, OwnedValue>, k: &str) -> bool {
    h.get(k).and_then(|v| bool::try_from(&**v).ok()).unwrap_or(false)
}

/// urgency — byte. Часть клиентов шлёт i32 или u32; всё остальное считаем normal (1).
fn hint_urgency(h: &HashMap<String, OwnedValue>) -> u8 {
    let Some(v) = h.get("urgency") else {
        return 1;
    };
    let n = if let Ok(b) = u8::try_from(&**v) {
        i64::from(b)
    } else if let Ok(i) = i32::try_from(&**v) {
        i64::from(i)
    } else if let Ok(u) = u32::try_from(&**v) {
        i64::from(u)
    } else {
        return 1;
    };
    n.clamp(0, 2) as u8
}

fn image_oversize(w: i32, h: i32, nbytes: usize) -> bool {
    nbytes > MAX_IMAGE_BYTES || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE
}

fn structure_image<'a>(f: &[Value<'a>]) -> Option<RawImage> {
    if f.len() != 7 {
        return None;
    }
    let w = i32::try_from(&f[0]).ok()?;
    let h = i32::try_from(&f[1]).ok()?;
    let rowstride = i32::try_from(&f[2]).ok()?;
    let alpha = bool::try_from(&f[3]).ok()?;
    let bits = i32::try_from(&f[4]).ok()?;
    let channels = i32::try_from(&f[5]).ok()?;
    let Value::Array(bytes) = &f[6] else {
        return None;
    };
    // Длину смотрим до копирования: отклонённую картинку не собираем вторым буфером.
    if image_oversize(w, h, bytes.len()) {
        return None;
    }
    let mut data = Vec::with_capacity(bytes.len());
    for el in bytes.inner() {
        data.push(u8::try_from(el).ok()?);
    }
    Some(RawImage { w, h, rowstride, alpha, bits, channels, data })
}

fn decode_image(v: &OwnedValue) -> Option<RawImage> {
    match &**v {
        Value::Structure(st) => structure_image(st.fields()),
        Value::Value(inner) => match inner.as_ref() {
            Value::Structure(st) => structure_image(st.fields()),
            _ => decode_image_owned(v),
        },
        _ => decode_image_owned(v),
    }
}

fn decode_image_owned(v: &OwnedValue) -> Option<RawImage> {
    let (w, h, rowstride, alpha, bits, channels, data) =
        <(i32, i32, i32, bool, i32, i32, Vec<u8>)>::try_from(v.try_clone().ok()?).ok()?;
    if image_oversize(w, h, data.len()) {
        return None;
    }
    Some(RawImage { w, h, rowstride, alpha, bits, channels, data })
}

/// image-data, иначе image_data, иначе icon_data. Битый или слишком большой hint пропускается.
fn hint_image(h: &HashMap<String, OwnedValue>) -> Option<RawImage> {
    for k in IMAGE_KEYS {
        if let Some(img) = h.get(k).and_then(decode_image) {
            return Some(img);
        }
    }
    None
}

/// Спека — пары (id, текст). Хвост без пары отбрасываем.
fn even_actions(mut actions: Vec<String>) -> Vec<String> {
    if actions.len() % 2 == 1 {
        actions.pop();
    }
    actions
}

/// Известные hints. x-kde-* и любые другие ключи не читаются и не логируются.
struct ParsedHints {
    urgency: u8,
    category: String,
    desktop_entry: String,
    image_path: String,
    image_data: Option<RawImage>,
    resident: bool,
    transient: bool,
    sound_file: String,
    sound_name: String,
    suppress_sound: bool,
    suppress_vibrate: bool,
    force_vibrate: bool,
}

fn parse_hints(h: &HashMap<String, OwnedValue>) -> ParsedHints {
    ParsedHints {
        urgency: hint_urgency(h),
        category: hint_str(h, "category"),
        desktop_entry: hint_str_alt(h, "desktop-entry", "desktop_entry"),
        image_path: hint_str_alt(h, "image-path", "image_path"),
        image_data: hint_image(h),
        resident: hint_bool(h, "resident"),
        transient: hint_bool(h, "transient"),
        sound_file: hint_str(h, "sound-file"),
        sound_name: hint_str(h, "sound-name"),
        suppress_sound: hint_bool(h, "suppress-sound"),
        // suppress-sound глушит только звук, на вибро не распространяется.
        suppress_vibrate: hint_bool(h, "x-n9-suppress-vibrate"),
        force_vibrate: hint_bool(h, "x-n9-vibrate"),
    }
}

#[interface(name = "org.freedesktop.Notifications")]
impl Fdo {
    fn get_capabilities(&self) -> Vec<&'static str> {
        CAPABILITIES.to_vec()
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let hints = parse_hints(&hints);
        // replaces_id и expire_timeout как пришли: -1/0 разбирает store.
        self.0.notify(NotifyIn {
            app_name,
            replaces: replaces_id,
            app_icon,
            summary,
            body,
            actions: even_actions(actions),
            urgency: hints.urgency,
            category: hints.category,
            desktop_entry: hints.desktop_entry,
            image_path: hints.image_path,
            image_data: hints.image_data,
            resident: hints.resident,
            transient: hints.transient,
            timeout_ms: expire_timeout,
            sound_file: hints.sound_file,
            sound_name: hints.sound_name,
            suppress_sound: hints.suppress_sound,
            suppress_vibrate: hints.suppress_vibrate,
            force_vibrate: hints.force_vibrate,
        })
    }

    fn close_notification(&self, id: u32) {
        self.0.close(id, R_CLOSED);
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        server_info()
    }

    // Сигналы спецификации 1.2. ActivationToken не объявляем: токена нет, пустой не шлём.
    #[zbus(signal)]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: String) -> zbus::Result<()>;
}

#[interface(name = "org.n9.Notifications1")]
impl N9 {
    /// (id, app_name, app_icon, summary, body, actions, ts_ms); app_icon = картинка, если есть, иначе значок приложения.
    fn list(&self) -> Vec<(u32, String, String, String, String, Vec<String>, i64)> {
        let st = self.0.lock();
        st.sorted()
            .into_iter()
            .map(|n| {
                let icon = if n.image.is_empty() { n.app_icon.clone() } else { n.image.clone() };
                (n.id, n.app_name.clone(), icon, n.summary.clone(), n.body.clone(), n.actions.clone(), n.ts_ms)
            })
            .collect()
    }

    /// Пачки по приложению: (key, app_name, count, ids). Новые группы первыми. Отдельного сигнала нет — тот же Changed.
    fn groups(&self) -> Vec<(String, String, u32, Vec<u32>)> {
        let st = self.0.lock();
        st.groups().into_iter().map(|g| (g.key, g.app_name, g.count as u32, g.ids)).collect()
    }

    /// Дополнительно: (urgency, category, desktop_entry, image, app_icon, resident) для уведомления.
    fn get_info(&self, id: u32) -> fdo::Result<(u8, String, String, String, String, bool)> {
        let st = self.0.lock();
        st.items
            .iter()
            .find(|n| n.id == id)
            .map(|n| (n.urgency, n.category.clone(), n.desktop_entry.clone(), n.image.clone(), n.app_icon.clone(), n.resident))
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("нет уведомления {id}")))
    }

    fn invoke(&self, id: u32, action: String) -> fdo::Result<()> {
        self.0.invoke(id, &action).map_err(fdo::Error::InvalidArgs)
    }

    fn dismiss(&self, id: u32) {
        self.0.close(id, crate::store::R_DISMISSED);
    }

    fn dismiss_all(&self) {
        self.0.dismiss_all();
    }

    #[zbus(property)]
    fn do_not_disturb(&self) -> bool {
        self.0.lock().dnd
    }
    #[zbus(property)]
    fn set_do_not_disturb(&self, v: bool) {
        self.0.set_dnd(v);
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn popup(emitter: &SignalEmitter<'_>, id: u32) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ov(v: Value<'static>) -> OwnedValue {
        v.try_to_owned().expect("owned")
    }

    fn hints(pairs: Vec<(&str, Value<'static>)>) -> HashMap<String, OwnedValue> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), ov(v))).collect()
    }

    #[test]
    fn capabilities_and_server_info() {
        assert_eq!(
            CAPABILITIES,
            ["body", "body-markup", "actions", "persistence", "icon-static", "sound", "x-n9-groups", "x-n9-vibrate"]
        );
        for banned in ["body-hyperlinks", "body-images", "action-icons", "icon-multi"] {
            assert!(!CAPABILITIES.contains(&banned), "{banned}");
        }
        let (name, vendor, ver, spec) = server_info();
        assert_eq!(name, "n9-notifyd");
        assert_eq!(vendor, "N9OS");
        assert_eq!(ver, env!("CARGO_PKG_VERSION"));
        assert_eq!(spec, "1.2");
    }

    #[test]
    fn urgency_byte_i32_u32_clamped() {
        assert_eq!(hint_urgency(&HashMap::new()), 1);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::U8(0))])), 0);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::U8(2))])), 2);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::U8(9))])), 2);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::I32(-4))])), 0);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::I32(1))])), 1);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::I32(50))])), 2);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::U32(2))])), 2);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::U32(u32::MAX))])), 2);
        assert_eq!(hint_urgency(&hints(vec![("urgency", Value::from("high"))])), 1);
    }

    #[test]
    fn actions_drop_odd_tail() {
        assert!(even_actions(vec![]).is_empty());
        assert_eq!(even_actions(vec!["only".into()]), Vec::<String>::new());
        assert_eq!(even_actions(vec!["a".into(), "A".into(), "b".into()]), vec!["a".to_string(), "A".to_string()]);
        assert_eq!(
            even_actions(vec!["default".into(), "Открыть".into()]),
            vec!["default".to_string(), "Открыть".to_string()]
        );
    }

    #[test]
    fn hints_known_only() {
        let data = vec![1u8, 2, 3, 4];
        let p = parse_hints(&hints(vec![
            ("category", Value::from("email")),
            ("desktop_entry", Value::from("legacy.desktop")),
            ("image_path", Value::from("file:///tmp/a.png")),
            ("resident", Value::Bool(true)),
            ("transient", Value::Bool(true)),
            ("sound-file", Value::from("/usr/share/sounds/x.oga")),
            ("sound-name", Value::from("message-new-instant")),
            ("suppress-sound", Value::Bool(true)),
            ("x-n9-suppress-vibrate", Value::Bool(true)),
            ("x-n9-vibrate", Value::Bool(true)),
            ("x-kde-origin-name", Value::from("kde")),
            ("x-kde-appname", Value::from("ignored")),
            ("urgency", Value::U8(0)),
            ("icon_data", Value::from((1i32, 1i32, 4i32, true, 8i32, 4i32, data.clone()))),
        ]));
        assert_eq!(p.urgency, 0);
        assert_eq!(p.category, "email");
        assert_eq!(p.desktop_entry, "legacy.desktop");
        assert_eq!(p.image_path, "file:///tmp/a.png");
        assert!(p.resident && p.transient && p.suppress_sound);
        assert!(p.suppress_vibrate && p.force_vibrate);
        assert_eq!(p.sound_file, "/usr/share/sounds/x.oga");
        assert_eq!(p.sound_name, "message-new-instant");
        let img = p.image_data.expect("icon_data");
        assert_eq!((img.w, img.h, img.channels, img.alpha), (1, 1, 4, true));
        assert_eq!(img.data, data);
        // suppress-sound сам по себе вибро не включает и не глушит.
        let only_sound = parse_hints(&hints(vec![("suppress-sound", Value::Bool(true))]));
        assert!(only_sound.suppress_sound);
        assert!(!only_sound.suppress_vibrate && !only_sound.force_vibrate);
    }

    #[test]
    fn hyphen_hints_win_and_defaults() {
        let p = parse_hints(&hints(vec![
            ("desktop-entry", Value::from("org.n9.App")),
            ("desktop_entry", Value::from("old")),
            ("image-path", Value::from("/icons/a.png")),
            ("image_path", Value::from("/icons/old.png")),
        ]));
        assert_eq!(p.desktop_entry, "org.n9.App");
        assert_eq!(p.image_path, "/icons/a.png");
        assert_eq!(p.urgency, 1);
        assert!(p.sound_file.is_empty() && p.sound_name.is_empty());
        assert!(!p.suppress_sound && !p.resident && !p.transient);
        assert!(!p.suppress_vibrate && !p.force_vibrate);
        assert!(p.image_data.is_none());
    }

    #[test]
    fn image_priority_and_size_cap() {
        let small = vec![9u8, 8, 7];
        let wide = (4097i32, 1i32, 3i32, false, 8i32, 3i32, small.clone());
        // Без суффикса литерал стал бы Vec<i32>, а спека ждёт ay (байты).
        let ok = (2i32, 1i32, 8i32, false, 8i32, 3i32, vec![255u8, 0, 0, 0, 255, 0, 9, 9]);
        let none = hint_image(&hints(vec![("image-data", Value::from(wide.clone()))]));
        assert!(none.is_none(), "сторона > 4096");
        assert!(hint_image(&hints(vec![("image-data", Value::from((1i32, 4097i32, 3i32, false, 8i32, 3i32, small.clone())))])).is_none());
        let edge = hint_image(&hints(vec![(
            "image_data",
            Value::from((4096i32, 1i32, 3i32, false, 8i32, 3i32, small.clone())),
        )]));
        assert_eq!(edge.unwrap().w, 4096, "сторона 4096 проходит");
        let both = hint_image(&hints(vec![
            ("image-data", Value::from(ok.clone())),
            ("icon_data", Value::from((1i32, 1i32, 4i32, true, 8i32, 4i32, vec![1u8, 2, 3, 4]))),
        ]));
        assert_eq!(both.unwrap().w, 2, "image-data важнее icon_data");
        let fallback = hint_image(&hints(vec![
            ("image-data", Value::from(wide)),
            ("icon_data", Value::from((1i32, 1i32, 3i32, false, 8i32, 3i32, small))),
        ]));
        assert_eq!(fallback.unwrap().w, 1, "слишком широкий image-data не затирает годный icon_data");
        assert!(!image_oversize(16, 16, 16 * 16 * 4));
        assert!(!image_oversize(4096, 4096, 8 * 1024 * 1024));
        assert!(image_oversize(1, 1, 8 * 1024 * 1024 + 1));
    }
}
