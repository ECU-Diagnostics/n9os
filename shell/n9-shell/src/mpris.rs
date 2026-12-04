// КОНТРАКТ: State, height, draw, poll, on_act, demo.
// Карточка медиаплеера (MPRIS2) вверху шторки уведомлений: название, исполнитель, назад/пауза/вперёд.
// Опрос только из shade::on_poll. Нет плеера — высота 0, место не занимаем. Не паниковать без шины.
use super::{Act, Hit, Shell};
use crate::draw::*;
use std::collections::HashMap;
use zbus::zvariant::{OwnedValue, Value};

#[derive(Default, Clone, Debug)]
pub(super) struct State {
    pub present: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub app: String,
    pub bus: String,
}

pub(super) fn height(st: &State) -> f32 {
    if st.present { 108.0 } else { 0.0 }
}

pub(super) fn draw(shell: &mut Shell, cv: &mut Cv, x: f32, y: f32, w: f32, dy: f32) -> f32 {
    let h = height(&shell.mpris);
    if h < 1.0 {
        return 0.0;
    }
    let c = super::shade::pal(shell);
    cv.rr(x, y, w, h - 6.0, 8.0, c.border, 1.0);
    cv.rr(x + 1.0, y + 1.0, w - 2.0, h - 8.0, 7.0, c.tile, 1.0);
    let title = if shell.mpris.title.is_empty() { shell.mpris.app.as_str() } else { shell.mpris.title.as_str() };
    cv.txt_fit(&mut shell.r.fonts.med, x + 12.0, y + 18.0, 14.0, title, w - 24.0, c.text, 1.0);
    cv.txt_fit(&mut shell.r.fonts.reg, x + 12.0, y + 36.0, 12.0, &shell.mpris.artist, w - 24.0, c.text2, 1.0);
    let labels = [("prev", Act::MprisPrev), ("play", Act::MprisPlay), ("next", Act::MprisNext)];
    let bw = 72.0;
    let total = bw * 3.0 + 16.0;
    let x0 = x + (w - total) / 2.0;
    for (i, (name, act)) in labels.iter().enumerate() {
        let bx = x0 + i as f32 * (bw + 8.0);
        cv.pill(bx, y + 48.0, bw, 40.0, c.bg, 1.0);
        let glyph = match *name {
            "prev" => "skip_previous",
            "next" => "skip_next",
            _ if shell.mpris.playing => "pause",
            _ => "play_arrow",
        };
        cv.ico(&mut shell.r.fonts, glyph, bx + bw / 2.0, y + 68.0, 22.0, c.text, 1.0);
        shell.hits_shade.push(Hit { x: bx, y: y + 46.0 + dy, w: bw, h: 48.0, act: *act });
    }
    h
}

pub(super) fn on_act(shell: &mut Shell, act: &Act) -> bool {
    let method = match act {
        Act::MprisPrev => "Previous",
        Act::MprisNext => "Next",
        Act::MprisPlay => "PlayPause",
        _ => return false,
    };
    if std::env::var_os("N9_DUMP").is_some() {
        if method == "PlayPause" {
            shell.mpris.playing = !shell.mpris.playing;
        }
        return true;
    }
    let bus = shell.mpris.bus.clone();
    if bus.is_empty() {
        return true;
    }
    std::thread::spawn(move || {
        let Ok(c) = zbus::blocking::Connection::session() else { return };
        let _ = c.call_method(Some(bus.as_str()), "/org/mpris/MediaPlayer2", Some("org.mpris.MediaPlayer2.Player"), method, &());
    });
    if method == "PlayPause" {
        shell.mpris.playing = !shell.mpris.playing;
    }
    true
}

pub(super) fn poll(st: &mut State) -> bool {
    if std::env::var_os("N9_DUMP").is_some() {
        return false;
    }
    let Ok(conn) = zbus::blocking::Connection::session() else {
        return clear_if_needed(st);
    };
    let Ok(m) = conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "ListNames", &()) else {
        return clear_if_needed(st);
    };
    let Ok(names) = m.body().deserialize::<Vec<String>>() else { return false };
    let Some(bus) = names.into_iter().find(|n| n.starts_with("org.mpris.MediaPlayer2.")) else {
        return clear_if_needed(st);
    };
    let playing = prop_string(&conn, &bus, "PlaybackStatus").map(|s| s == "Playing").unwrap_or(false);
    let meta = prop_title_artist(&conn, &bus);
    let app = prop_string(&conn, &bus, "Identity").unwrap_or_default();
    let (title, artist) = meta.unwrap_or_default();
    let next = State { present: true, playing, title, artist, app, bus };
    let ch = next.present != st.present || next.playing != st.playing || next.title != st.title || next.artist != st.artist;
    *st = next;
    ch
}

fn clear_if_needed(st: &mut State) -> bool {
    if !st.present {
        return false;
    }
    *st = State::default();
    true
}

fn prop_string(conn: &zbus::blocking::Connection, bus: &str, name: &str) -> Option<String> {
    let iface = if name == "Identity" { "org.mpris.MediaPlayer2" } else { "org.mpris.MediaPlayer2.Player" };
    let m = conn
        .call_method(Some(bus), "/org/mpris/MediaPlayer2", Some("org.freedesktop.DBus.Properties"), "Get", &(iface, name))
        .ok()?;
    let v: OwnedValue = m.body().deserialize().ok()?;
    String::try_from(v).ok()
}

/// Get(Metadata) → a{sv}. Сначала сам словарь, затем один вложенный слой v.
fn metadata_map(v: OwnedValue) -> Option<HashMap<String, OwnedValue>> {
    let cloned = v.try_clone().ok()?;
    if let Ok(map) = HashMap::<String, OwnedValue>::try_from(cloned) {
        return Some(map);
    }
    let inner = Value::from(v).downcast::<OwnedValue>().ok()?;
    HashMap::try_from(inner).ok()
}

fn prop<T: TryFrom<OwnedValue>>(m: &HashMap<String, OwnedValue>, k: &str) -> Option<T> {
    m.get(k)?.try_clone().ok()?.try_into().ok()
}

fn title_artist_from(v: OwnedValue) -> Option<(String, String)> {
    let map = metadata_map(v)?;
    let title = prop::<String>(&map, "xesam:title").unwrap_or_default();
    let artist = match prop::<Vec<String>>(&map, "xesam:artist") {
        Some(list) => list.into_iter().next().unwrap_or_default(),
        None => prop::<String>(&map, "xesam:artist").unwrap_or_default(),
    };
    Some((title, artist))
}

fn prop_title_artist(conn: &zbus::blocking::Connection, bus: &str) -> Option<(String, String)> {
    let m = conn
        .call_method(
            Some(bus),
            "/org/mpris/MediaPlayer2",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.mpris.MediaPlayer2.Player", "Metadata"),
        )
        .ok()?;
    let v: OwnedValue = m.body().deserialize().ok()?;
    title_artist_from(v)
}

pub(super) fn demo(shell: &mut Shell) {
    shell.mpris = State {
        present: true,
        playing: true,
        title: "Ночной город".into(),
        artist: "Демо".into(),
        app: "Музыка".into(),
        bus: String::new(),
    };
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{demo, height, on_act, poll, title_artist_from, State};
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedValue, Value};

    #[test]
    fn hidden_without_player() {
        let s = State::default();
        assert_eq!(height(&s), 0.0);
    }

    #[test]
    fn play_toggles_in_dump() {
        let _hold = crate::sys::EnvTestGuard::acquire();
        std::env::set_var("N9_DUMP", "1");
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        demo(&mut s);
        assert!(s.mpris.playing);
        assert!(!poll(&mut s.mpris));
        assert!(s.mpris.present);
        assert!(on_act(&mut s, &Act::MprisPlay));
        assert!(!s.mpris.playing);
        assert!(on_act(&mut s, &Act::MprisNext));
        assert!(!s.mpris.playing);
        std::env::remove_var("N9_DUMP");
    }

    #[test]
    fn metadata_title_and_artist() {
        let ov = |v: Value| OwnedValue::try_from(v).unwrap();
        let mut meta: HashMap<String, OwnedValue> = HashMap::new();
        meta.insert("xesam:title".into(), ov(Value::from("Ночь")));
        meta.insert("xesam:artist".into(), ov(Value::from(vec!["Первый".to_string(), "Второй".to_string()])));
        let (title, artist) = title_artist_from(OwnedValue::from(meta)).unwrap();
        assert_eq!(title, "Ночь");
        assert_eq!(artist, "Первый");

        let mut one: HashMap<String, OwnedValue> = HashMap::new();
        one.insert("xesam:title".into(), ov(Value::from("Тишина")));
        one.insert("xesam:artist".into(), ov(Value::from("Соло")));
        let (title, artist) = title_artist_from(OwnedValue::from(one)).unwrap();
        assert_eq!(title, "Тишина");
        assert_eq!(artist, "Соло");

        let mut empty: HashMap<String, OwnedValue> = HashMap::new();
        empty.insert("xesam:artist".into(), ov(Value::from(Vec::<String>::new())));
        let (_, artist) = title_artist_from(OwnedValue::from(empty)).unwrap();
        assert!(artist.is_empty());
        assert!(title_artist_from(ov(Value::from("нет"))).is_none());
    }
}
