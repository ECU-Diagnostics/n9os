// КОНТРАКТ: State, height, draw, poll, on_act, demo.
// Карточка медиаплеера (MPRIS2) вверху шторки уведомлений: название, исполнитель, назад/пауза/вперёд.
// Опрос только из shade::on_poll. Нет плеера — высота 0, место не занимаем. Не паниковать без шины.
// Вызовы шины — в своём потоке «n9-mpris» (`Worker`, им же пользуется qs_menu) с одним соединением и потолком ответа MPRIS_TIMEOUT:
// плеер, замороженный n9-appd, не отвечает вовсе, и синхронный Get в главном потоке вешал
// оболочку целиком (аудит 07.12, п. 2). Главный поток ждёт свежий ответ не дольше POLL_WAIT.
use super::{Act, Hit, Shell};
use crate::draw::*;
use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
use zbus::zvariant::{OwnedValue, Value};

/// Потолок ответа плеера и шины.
const MPRIS_TIMEOUT: Duration = Duration::from_millis(400);
/// Сколько главный поток ждёт ответ рабочего потока за один опрос. Не дождался —
/// карточка обновится следующим опросом шторки (раз в 3 с).
const POLL_WAIT: Duration = Duration::from_millis(150);

#[derive(Default, Clone, Debug, PartialEq)]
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
        let Some(c) = connect() else { return };
        let _ = c.call_method(Some(bus.as_str()), "/org/mpris/MediaPlayer2", Some("org.mpris.MediaPlayer2.Player"), method, &());
    });
    if method == "PlayPause" {
        shell.mpris.playing = !shell.mpris.playing;
    }
    true
}

fn connect() -> Option<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session().ok()?.method_timeout(MPRIS_TIMEOUT).build().ok()
}

/// Итог одного опроса шины.
#[derive(Debug, Clone, PartialEq)]
enum Fetch {
    /// Плеера нет или шина недоступна: карточку убрать.
    NoPlayer,
    Player(State),
    /// Ни один плеер не ответил за потолок (заморожены, зависли): карточку оставить как была.
    Unknown,
}

/// Ответ одного плеера на Get(PlaybackStatus).
#[derive(Debug, Clone, PartialEq)]
enum Probe {
    Status(String),
    /// Ответил, но свойства нет или оно не строка: плеер жив, считаем на паузе (как раньше).
    NoStatus,
    /// Не ответил за потолок или уже ушёл с шины: спросить следующего.
    Silent,
}

/// Кого показать в карточке.
#[derive(Debug, Clone, PartialEq)]
enum Pick {
    NoPlayer,
    /// Плееры есть, но ни один не ответил.
    Silent,
    Found { bus: String, playing: bool },
}

/// Первый ответивший org.mpris.* по порядку. Замолчавший не держит карточку: идём к следующему.
fn pick_player(names: impl IntoIterator<Item = String>, mut probe: impl FnMut(&str) -> Probe) -> Pick {
    let mut any = false;
    for bus in names.into_iter().filter(|n| n.starts_with("org.mpris.MediaPlayer2.")) {
        any = true;
        match probe(&bus) {
            Probe::Status(s) => return Pick::Found { playing: s == "Playing", bus },
            Probe::NoStatus => return Pick::Found { bus, playing: false },
            Probe::Silent => {}
        }
    }
    if any { Pick::Silent } else { Pick::NoPlayer }
}

/// Ошибка D-Bus значит «плеер не ответил», а не «ответил отказом».
fn no_answer_error(name: &str) -> bool {
    matches!(
        name,
        "org.freedesktop.DBus.Error.NoReply"
            | "org.freedesktop.DBus.Error.Timeout"
            | "org.freedesktop.DBus.Error.TimedOut"
            | "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.Disconnected"
    )
}

struct Slot<T> {
    /// Запрос отдан рабочему потоку, ответа ещё нет.
    busy: bool,
    result: Option<T>,
}

/// Рабочий поток для медленных опросов шторки (MPRIS, nmcli/bluetoothctl): один запрос
/// за раз, ответ кладёт в `slot`. Главный поток ждёт его не дольше заданного.
pub(super) struct Worker<Q, T> {
    req: SyncSender<Q>,
    slot: Arc<(Mutex<Slot<T>>, Condvar)>,
}

impl<Q: Send + 'static, T: Send + 'static> Worker<Q, T> {
    pub(super) fn start(name: &str, fetch: impl FnMut(Q) -> T + Send + 'static) -> Option<Self> {
        Self::start_notify(name, fetch, || {})
    }

    /// Как `start`, но после каждого готового ответа зовёт `done` (будит главный цикл),
    /// чтобы ответ, не уложившийся в ожидание `poll`, забрали `take` сразу, а не следующим опросом.
    pub(super) fn start_notify(name: &str, mut fetch: impl FnMut(Q) -> T + Send + 'static, done: impl Fn() + Send + 'static) -> Option<Self> {
        let (req, rx) = sync_channel::<Q>(1);
        let slot = Arc::new((Mutex::new(Slot { busy: false, result: None }), Condvar::new()));
        let slot2 = slot.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                for q in rx {
                    let f = fetch(q);
                    let (lock, cv) = &*slot2;
                    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    g.result = Some(f);
                    g.busy = false;
                    cv.notify_all();
                    drop(g);
                    done();
                }
            })
            .ok()?;
        Some(Self { req, slot })
    }

    /// Отдать новый запрос (если прежний уже отвечен), подождать ответ не дольше `wait`
    /// и забрать последний готовый результат. Поток занят зависшим опросом — не ждём вовсе.
    pub(super) fn poll(&self, q: Q, wait: Duration) -> Option<T> {
        let (lock, cv) = &*self.slot;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !g.busy && self.req.try_send(q).is_ok() {
            g.busy = true;
            g = cv.wait_timeout_while(g, wait, |s| s.busy).unwrap_or_else(|e| e.into_inner()).0;
        }
        g.result.take()
    }

    /// Забрать готовый ответ без нового запроса и без ожидания.
    pub(super) fn take(&self) -> Option<T> {
        self.slot.0.lock().unwrap_or_else(|e| e.into_inner()).result.take()
    }
}

fn worker() -> Option<&'static Worker<(), Fetch>> {
    static W: OnceLock<Option<Worker<(), Fetch>>> = OnceLock::new();
    W.get_or_init(|| {
        let mut conn: Option<zbus::blocking::Connection> = None;
        Worker::start("n9-mpris", move |()| fetch(&mut conn))
    })
    .as_ref()
}

pub(super) fn poll(st: &mut State) -> bool {
    if std::env::var_os("N9_DUMP").is_some() {
        return false;
    }
    match worker().and_then(|w| w.poll((), POLL_WAIT)) {
        Some(f) => apply(st, f),
        None => false,
    }
}

fn apply(st: &mut State, f: Fetch) -> bool {
    match f {
        Fetch::Unknown => false,
        Fetch::NoPlayer => clear_if_needed(st),
        Fetch::Player(next) => {
            let ch = next.present != st.present || next.playing != st.playing || next.title != st.title || next.artist != st.artist;
            *st = next;
            ch
        }
    }
}

/// Один опрос в рабочем потоке. Соединение одно на всё время; шина отвалилась — переподключиться в следующий раз.
fn fetch(conn: &mut Option<zbus::blocking::Connection>) -> Fetch {
    if conn.is_none() {
        *conn = connect();
    }
    let Some(c) = conn.as_ref() else { return Fetch::NoPlayer };
    let Ok(m) = c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "ListNames", &()) else {
        *conn = None;
        return Fetch::NoPlayer;
    };
    let Ok(names) = m.body().deserialize::<Vec<String>>() else { return Fetch::Unknown };
    // Плеер, не ответивший на первый вызов (заморожен, завис), пропускаем: остальные его свойства не ждать.
    let (bus, playing) = match pick_player(names, |bus| probe_status(c, bus)) {
        Pick::NoPlayer => return Fetch::NoPlayer,
        Pick::Silent => return Fetch::Unknown,
        Pick::Found { bus, playing } => (bus, playing),
    };
    let meta = prop_title_artist(c, &bus);
    let app = prop_string(c, &bus, "Identity").unwrap_or_default();
    let (title, artist) = meta.unwrap_or_default();
    Fetch::Player(State { present: true, playing, title, artist, app, bus })
}

fn clear_if_needed(st: &mut State) -> bool {
    if !st.present {
        return false;
    }
    *st = State::default();
    true
}

fn probe_status(conn: &zbus::blocking::Connection, bus: &str) -> Probe {
    let r = conn.call_method(
        Some(bus),
        "/org/mpris/MediaPlayer2",
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &("org.mpris.MediaPlayer2.Player", "PlaybackStatus"),
    );
    match r {
        Ok(m) => match m.body().deserialize::<OwnedValue>().ok().and_then(|v| String::try_from(v).ok()) {
            Some(s) => Probe::Status(s),
            None => Probe::NoStatus,
        },
        Err(zbus::Error::MethodError(name, _, _)) if !no_answer_error(name.as_str()) => Probe::NoStatus,
        Err(_) => Probe::Silent,
    }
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
    use super::{apply, demo, height, no_answer_error, on_act, pick_player, poll, title_artist_from, Fetch, Pick, Probe, State, Worker};
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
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
    fn hung_player_does_not_block_poll() {
        // Плеер не отвечает 2 с: главный поток ждёт не дольше потолка, второй опрос не ждёт вовсе.
        let w = Worker::start("t", |()| {
            std::thread::sleep(Duration::from_secs(2));
            Fetch::NoPlayer
        })
        .unwrap();
        let t = Instant::now();
        assert_eq!(w.poll((), Duration::from_millis(100)), None);
        assert!(t.elapsed() < Duration::from_millis(600), "{:?}", t.elapsed());
        let t = Instant::now();
        assert_eq!(w.poll((), Duration::from_millis(100)), None);
        assert!(t.elapsed() < Duration::from_millis(50), "{:?}", t.elapsed());
    }

    #[test]
    fn quick_answer_is_taken_in_same_poll() {
        let mut n = 0;
        let w = Worker::start("t", move |()| {
            n += 1;
            Fetch::Player(State { present: true, title: format!("{n}"), ..Default::default() })
        })
        .unwrap();
        let f = w.poll((), Duration::from_secs(2)).unwrap();
        assert_eq!(f, Fetch::Player(State { present: true, title: "1".into(), ..Default::default() }));
        assert!(matches!(w.poll((), Duration::from_secs(2)), Some(Fetch::Player(s)) if s.title == "2"));
    }

    #[test]
    fn late_answer_wakes_and_is_taken_without_new_request() {
        // Ответ дольше ожидания poll: поток будит главный цикл, тот забирает ответ через take.
        let (tx, rx) = std::sync::mpsc::channel();
        let mut n = 0;
        let w = Worker::start_notify(
            "t",
            move |()| {
                n += 1;
                std::thread::sleep(Duration::from_millis(200));
                Fetch::Player(State { present: true, title: format!("{n}"), ..Default::default() })
            },
            move || {
                let _ = tx.send(());
            },
        )
        .unwrap();
        assert_eq!(w.take(), None);
        assert_eq!(w.poll((), Duration::from_millis(10)), None);
        rx.recv_timeout(Duration::from_secs(2)).expect("поток не разбудил");
        assert!(matches!(w.take(), Some(Fetch::Player(s)) if s.title == "1"));
        // take не отдаёт новый запрос
        assert_eq!(w.take(), None);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn frozen_player_is_skipped_and_statusless_is_paused() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let a = "org.mpris.MediaPlayer2.a";
        let b = "org.mpris.MediaPlayer2.b";
        // первый заморожен, второй играет — карточка второго
        let mut asked = Vec::new();
        let p = pick_player(names(&["org.x", a, b]), |n| {
            asked.push(n.to_string());
            if n == a { Probe::Silent } else { Probe::Status("Playing".into()) }
        });
        assert_eq!(p, Pick::Found { bus: b.into(), playing: true });
        assert_eq!(asked, vec![a.to_string(), b.to_string()]);
        // ответил без PlaybackStatus — на паузе, дальше не спрашиваем
        let p = pick_player(names(&[a, b]), |n| if n == a { Probe::NoStatus } else { panic!("лишний вызов") });
        assert_eq!(p, Pick::Found { bus: a.into(), playing: false });
        assert_eq!(pick_player(names(&[a, b]), |_| Probe::Silent), Pick::Silent);
        assert_eq!(pick_player(names(&["org.x"]), |_| Probe::Silent), Pick::NoPlayer);
        assert_eq!(pick_player(names(&[a]), |_| Probe::Status("Paused".into())), Pick::Found { bus: a.into(), playing: false });
    }

    #[test]
    fn dbus_error_kinds() {
        assert!(no_answer_error("org.freedesktop.DBus.Error.NoReply"));
        assert!(no_answer_error("org.freedesktop.DBus.Error.ServiceUnknown"));
        assert!(!no_answer_error("org.freedesktop.DBus.Error.UnknownProperty"));
        assert!(!no_answer_error("org.freedesktop.DBus.Error.InvalidArgs"));
    }

    #[test]
    fn unknown_keeps_card_noplayer_clears() {
        let mut s = State { present: true, title: "Песня".into(), ..Default::default() };
        assert!(!apply(&mut s, Fetch::Unknown));
        assert!(s.present && s.title == "Песня");
        let next = State { playing: true, ..s.clone() };
        assert!(apply(&mut s, Fetch::Player(next)));
        assert!(s.playing);
        assert!(apply(&mut s, Fetch::NoPlayer));
        assert!(!s.present);
        assert!(!apply(&mut s, Fetch::NoPlayer));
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
