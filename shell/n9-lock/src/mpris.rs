//! MPRIS на экране блокировки: чтение остаётся в watch_media.
//! Команды Previous/PlayPause/Next шлёт только send_cmd.

use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{Array, Value};
use zbus::{MatchRule, message::Type};

const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const NAME_PREFIX: &str = "org.mpris.MediaPlayer2.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

/// status: "Playing"/"Paused"/"Stopped". Stopped или пустые title и artist -> None.
/// artist — уже склеенные через ", " имена.
pub fn now_playing(status: &str, title: &str, artist: &str) -> Option<NowPlaying> {
    if status == "Stopped" || (title.is_empty() && artist.is_empty()) {
        return None;
    }
    Some(NowPlaying { title: title.to_string(), artist: artist.to_string(), playing: status == "Playing" })
}

/// Кнопка плеера. На шину уходит одноимённый метод Player, без аргументов.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Previous,
    PlayPause,
    Next,
}

/// Имя метода org.mpris.MediaPlayer2.Player. Шину не трогает.
pub fn cmd_method(cmd: Cmd) -> &'static str {
    match cmd {
        Cmd::Previous => "Previous",
        Cmd::PlayPause => "PlayPause",
        Cmd::Next => "Next",
    }
}

/// Metadata (a{sv}): xesam:title — строка, xesam:artist — массив строк (или одна строка).
/// Нет полей — пустые строки. Шину не трогает.
pub fn meta_title_artist(value: &Value) -> (String, String) {
    let dict = match value {
        Value::Dict(d) => d,
        Value::Value(inner) => match inner.as_ref() {
            Value::Dict(d) => d,
            _ => return (String::new(), String::new()),
        },
        _ => return (String::new(), String::new()),
    };
    let mut title = String::new();
    let mut artist = String::new();
    for (k, v) in dict.iter() {
        let Some(key) = text_of(k) else { continue };
        if key == "xesam:title" {
            title = text_of(v).unwrap_or_default();
        } else if key == "xesam:artist" {
            artist = artists_of(v);
        }
    }
    (title, artist)
}

fn text_of(v: &Value<'_>) -> Option<String> {
    match v {
        Value::Value(inner) => text_of(inner),
        _ => <&str>::try_from(v).ok().map(str::to_string),
    }
}

fn artists_of(v: &Value<'_>) -> String {
    match v {
        Value::Value(inner) => artists_of(inner),
        Value::Array(arr) => join_artists(arr),
        _ => text_of(v).unwrap_or_default(),
    }
}

fn join_artists(arr: &Array<'_>) -> String {
    arr.inner().iter().filter_map(text_of).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

/// Сессионная шина, имена org.mpris.MediaPlayer2.*, путь /org/mpris/MediaPlayer2.
/// Свойства Player: PlaybackStatus, Metadata. На PropertiesChanged и на каждый удачный обход — push.
/// Нет плеера (или нечего показать) -> push(None). Ошибки глотаются, пауза 5 с.
/// Сам плеер не трогает: команды только через send_cmd.
pub fn watch_media(mut push: impl FnMut(Option<NowPlaying>) + Send + 'static) {
    loop {
        if let Err(e) = media_loop(&mut push) {
            eprintln!("n9-lock: mpris: {e}");
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn media_loop(push: &mut impl FnMut(Option<NowPlaying>)) -> zbus::Result<()> {
    let conn = Connection::session()?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .path(PLAYER_PATH)?
        .add_arg(PLAYER_IFACE)?
        .build();
    let iter = MessageIterator::for_match_rule(rule, &conn, Some(32))?;
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        for msg in iter {
            if msg.is_err() || tx.send(()).is_err() {
                break;
            }
        }
    });
    loop {
        match scan_players(&conn) {
            Ok(snap) => push(snap),
            Err(e) => eprintln!("n9-lock: mpris: {e}"),
        }
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(()) => {
                while rx.try_recv().is_ok() {}
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(zbus::Error::Failure("поток PropertiesChanged оборвался".into()));
            }
        }
    }
}

fn scan_players(conn: &Connection) -> zbus::Result<Option<NowPlaying>> {
    Ok(chosen_player(conn)?.map(|(_, np)| np))
}

/// Играющий плеер, иначе первый на паузе. Stopped и пустые title+artist пропускаем — как показ scan_players.
fn chosen_player(conn: &Connection) -> zbus::Result<Option<(String, NowPlaying)>> {
    let bus = Proxy::new(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus")?;
    let names: Vec<String> = bus.call("ListNames", &())?;
    let mut paused = None;
    for name in names {
        if !name.starts_with(NAME_PREFIX) {
            continue;
        }
        let Some(np) = read_player(conn, &name) else { continue };
        if np.playing {
            return Ok(Some((name, np)));
        }
        if paused.is_none() {
            paused = Some((name, np));
        }
    }
    Ok(paused)
}

/// В отдельном потоке: кадр не ждёт шину. Нет подходящего плеера — тихий выход.
/// Ошибка — одна строка в stderr, без паники и без названия трека.
pub fn send_cmd(cmd: Cmd) {
    let started = std::thread::Builder::new().name("n9-mpris-cmd".into()).spawn(move || {
        if let Err(e) = send_cmd_bus(cmd) {
            eprintln!("n9-lock: mpris {}: {}", cmd_method(cmd), one_line(&e));
        }
    });
    if let Err(e) = started {
        eprintln!("n9-lock: mpris {}: {}", cmd_method(cmd), one_line(&e));
    }
}

fn one_line(err: &impl std::fmt::Display) -> String {
    err.to_string().replace(['\n', '\r'], " ")
}

fn send_cmd_bus(cmd: Cmd) -> zbus::Result<()> {
    let conn = Connection::session()?;
    let Some((name, _)) = chosen_player(&conn)? else {
        return Ok(());
    };
    let p = Proxy::new(&conn, name.as_str(), PLAYER_PATH, PLAYER_IFACE)?;
    // Previous / PlayPause / Next — без аргументов.
    let _reply = p.call_method(cmd_method(cmd), &())?;
    Ok(())
}

fn read_player(conn: &Connection, name: &str) -> Option<NowPlaying> {
    let p = Proxy::new(conn, name, PLAYER_PATH, PLAYER_IFACE).ok()?;
    let status: String = p.get_property("PlaybackStatus").ok()?;
    let meta: zbus::zvariant::OwnedValue = p.get_property("Metadata").ok()?;
    let (title, artist) = meta_title_artist(&meta);
    now_playing(&status, &title, &artist)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn now_playing_states() {
        let p = now_playing("Playing", "Песня", "Исполнитель").unwrap();
        assert_eq!(p.title, "Песня");
        assert_eq!(p.artist, "Исполнитель");
        assert!(p.playing);

        let p = now_playing("Paused", "Песня", "Исполнитель").unwrap();
        assert_eq!(p.title, "Песня");
        assert!(!p.playing);

        assert!(now_playing("Stopped", "Песня", "Исполнитель").is_none());
        assert!(now_playing("Playing", "", "").is_none());
        assert!(now_playing("Paused", "", "").is_none());
    }

    #[test]
    fn meta_title_and_artists() {
        let mut map: HashMap<&str, Value> = HashMap::new();
        map.insert("xesam:title", Value::from("Песня"));
        map.insert("xesam:artist", Value::Array(Array::from(vec!["А".to_string(), "Б".to_string()])));
        let value = Value::from(zbus::zvariant::Dict::from(map));
        let (title, artist) = meta_title_artist(&value);
        assert_eq!(title, "Песня");
        assert_eq!(artist, "А, Б");
        assert_eq!(meta_title_artist(&Value::from("нет")), (String::new(), String::new()));
    }

    #[test]
    fn cmd_method_names() {
        assert_eq!(cmd_method(Cmd::Previous), "Previous");
        assert_eq!(cmd_method(Cmd::PlayPause), "PlayPause");
        assert_eq!(cmd_method(Cmd::Next), "Next");
    }
}
