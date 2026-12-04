// D-Bus: logind (сигнал Lock, LockedHint) и список уведомлений n9-notifyd.
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

#[path = "sleep.rs"]
mod sleep;
#[path = "mpris.rs"]
mod mpris;
#[path = "emergency.rs"]
mod emergency;
pub use sleep::{should_lock_on_prepare, watch_prepare_for_sleep};
pub use mpris::{Cmd, NowPlaying, send_cmd, watch_media};
pub use emergency::{emergency_number, place_emergency};

const LOGIN: &str = "org.freedesktop.login1";

/// Кандидат-сессия для последнего шага поиска (поля logind Session).
#[derive(Clone, Debug, PartialEq)]
pub struct Cand {
    pub seat: String,
    pub typ: String,
    pub state: String,
    pub class: String,
}

/// Выбор среди сессий пользователя: seat0, Type wayland/tty, State active; класс user лучше greeter, остальные худшие.
pub fn pick_session(c: &[Cand]) -> Option<usize> {
    let rank = |x: &Cand| match x.class.as_str() {
        "user" => 0,
        "greeter" => 1,
        _ => 2,
    };
    c.iter()
        .enumerate()
        .filter(|(_, x)| x.seat == "seat0" && (x.typ == "wayland" || x.typ == "tty") && x.state == "active")
        .min_by_key(|(_, x)| rank(x))
        .map(|(i, _)| i)
}

/// Путь сессии logind. user-служба (systemd --user) не лежит в scope сессии, поэтому GetSessionByPID
/// даёт NoSessionForPID. Цепочка: $XDG_SESSION_ID -> GetSessionByPID -> User.Display -> перебор сессий seat0.
fn resolve_session(c: &Connection) -> zbus::Result<OwnedObjectPath> {
    let m = Proxy::new(c, LOGIN, "/org/freedesktop/login1", "org.freedesktop.login1.Manager")?;
    if let Ok(id) = std::env::var("XDG_SESSION_ID") {
        if !id.is_empty() {
            if let Ok(p) = m.call::<_, _, OwnedObjectPath>("GetSession", &(id,)) {
                return Ok(p);
            }
        }
    }
    let first = match m.call::<_, _, OwnedObjectPath>("GetSessionByPID", &(std::process::id(),)) {
        Ok(p) => return Ok(p),
        Err(e) => e,
    };
    let uid = unsafe { libc::getuid() };
    // Display-сессия пользователя (в greetd их может быть несколько: greeter и user)
    if let Ok(up) = m.call::<_, _, OwnedObjectPath>("GetUser", &(uid,)) {
        if let Ok(u) = Proxy::new(c, LOGIN, up.as_str().to_owned(), "org.freedesktop.login1.User") {
            if let Ok((id, path)) = u.get_property::<(String, OwnedObjectPath)>("Display") {
                if !id.is_empty() && path.as_str() != "/" {
                    return Ok(path);
                }
            }
        }
    }
    let rows: Vec<(String, u32, String, String, OwnedObjectPath)> = m.call("ListSessions", &())?;
    let mut paths = Vec::new();
    let mut cands = Vec::new();
    for (_, u, _, _, path) in rows {
        if u != uid {
            continue;
        }
        let Ok(sp) = Proxy::new(c, LOGIN, path.as_str().to_owned(), "org.freedesktop.login1.Session") else { continue };
        let seat = sp.get_property::<(String, OwnedObjectPath)>("Seat").map(|s| s.0).unwrap_or_default();
        cands.push(Cand {
            seat,
            typ: sp.get_property("Type").unwrap_or_default(),
            state: sp.get_property("State").unwrap_or_default(),
            class: sp.get_property("Class").unwrap_or_default(),
        });
        paths.push(path);
    }
    match pick_session(&cands) {
        Some(i) => Ok(paths.swap_remove(i)),
        None => Err(first),
    }
}

fn session_proxy(c: &Connection) -> zbus::Result<Proxy<'static>> {
    let path = resolve_session(c)?;
    Proxy::new(c, LOGIN, path.as_str().to_owned(), "org.freedesktop.login1.Session")
}

/// Блокирующий цикл: на каждый сигнал Session.Lock вызывает `on_lock`. Если сессия исчезла (выход, смена greeter/user),
/// ищет её заново. Возвращается только при ошибке шины.
pub fn watch_lock(mut on_lock: impl FnMut()) -> zbus::Result<()> {
    let c = Connection::system()?;
    loop {
        let s = session_proxy(&c)?;
        let path = s.path().to_string();
        let sig = s.receive_signal("Lock")?;
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            for _ in sig {
                if tx.send(()).is_err() {
                    break;
                }
            }
        });
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(60)) {
                Ok(()) => on_lock(),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // сессия ещё есть? Нет -> ищем заново
                    if s.get_property::<String>("Id").is_err() {
                        eprintln!("n9-lock: сессия {path} исчезла, ищу заново");
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }
}

/// logind LockedHint (для индикаторов/других сервисов). Ошибки не фатальны.
pub fn set_locked_hint(v: bool) {
    let r = (|| -> zbus::Result<()> {
        let c = Connection::system()?;
        let s = session_proxy(&c)?;
        s.call_method("SetLockedHint", &(v,))?;
        Ok(())
    })();
    if let Err(e) = r {
        eprintln!("n9-lock: SetLockedHint({v}): {e}");
    }
}

// ---------- уведомления ----------
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub app: String,
    pub summary: String,
    pub private: bool,
}

/// Приложения, чьё содержимое на заблокированном экране не показываем (только «Новое сообщение»).
pub fn is_private(app: &str) -> bool {
    let a = app.to_lowercase();
    ["sms", "message", "сообщ", "mail", "почт", "telegram", "whatsapp", "signal", "matrix", "chat", "чат", "bank", "банк", "dialer", "phone", "звон"]
        .iter()
        .any(|k| a.contains(k))
}

/// Человеческое имя для карточки замка. Сырой id вроде n9-sms не возвращать.
/// Только подпись: Card.app остаётся сырым, is_private смотрит на него.
pub fn app_label(app: &str) -> String {
    if app.is_empty() {
        return "Приложение".to_string();
    }
    let low = app.to_lowercase();
    if has_any(&low, &["sms", "message", "сообщ"]) {
        return "Сообщения".to_string();
    }
    if has_any(&low, &["dialer", "phone", "звон", "call"]) {
        return "Телефон".to_string();
    }
    if has_any(&low, &["calendar", "календар"]) {
        return "Календарь".to_string();
    }
    if has_any(&low, &["download", "загруз"]) {
        return "Загрузки".to_string();
    }
    if has_any(&low, &["settings", "настрой"]) {
        return "Настройки".to_string();
    }
    if has_any(&low, &["clock", "час"]) {
        return "Часы".to_string();
    }
    if has_any(&low, &["mail", "почт"]) {
        return "Почта".to_string();
    }
    label_rest(app)
}

fn has_any(low: &str, keys: &[&str]) -> bool {
    keys.iter().any(|k| low.contains(k))
}

/// Нет словарного совпадения: снять n9- / org.n9. и не показывать сырой id с точками.
fn label_rest(app: &str) -> String {
    let name = strip_n9_prefix(app.to_string());
    let name = if name.contains('.') {
        strip_n9_prefix(last_segment(&name))
    } else {
        name
    };
    cap_first(&name)
}

fn strip_n9_prefix(mut name: String) -> String {
    loop {
        let low = name.to_lowercase();
        if low.starts_with("org.n9.") {
            name = name["org.n9.".len()..].to_string();
            continue;
        }
        if low.starts_with("n9-") {
            name = name["n9-".len()..].to_string();
            continue;
        }
        return name;
    }
}

fn last_segment(name: &str) -> String {
    name.rsplit('.').find(|part| !part.is_empty()).unwrap_or("").to_string()
}

fn cap_first(name: &str) -> String {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return "Приложение".to_string();
    };
    let mut out = first.to_uppercase().collect::<String>();
    out.push_str(chars.as_str());
    out
}

type Row = (u32, String, String, String, String, Vec<String>, i64);

/// true только если N9_LOCK_SHOW_CONTENT=1 или в конфиге `show_content = true`. Иначе false.
/// Файл: $N9_CONFIG_DIR/lock.toml, иначе ~/.config/n9/lock.toml. Ошибка чтения = false.
pub fn lock_show_content() -> bool {
    if std::env::var("N9_LOCK_SHOW_CONTENT").ok().as_deref() == Some("1") {
        return true;
    }
    match std::fs::read_to_string(lock_config_path()) {
        Ok(text) => parse_show_content(&text),
        Err(_) => false,
    }
}

fn lock_config_path() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("N9_CONFIG_DIR") {
        if !dir.is_empty() {
            return std::path::Path::new(&dir).join("lock.toml");
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::Path::new(&home).join(".config/n9/lock.toml")
}

/// Ищет присваивание `show_content` = true/false. Иначе false. Без крейта toml.
/// Последнее распознанное true/false побеждает. Комментарии после `#` не считаются.
pub fn parse_show_content(toml_text: &str) -> bool {
    let mut show = false;
    for raw in toml_text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((key, val)) = line.split_once('=') else { continue };
        let key = key.trim().trim_matches('"').trim_matches('\'');
        if key != "show_content" {
            continue;
        }
        match val.trim().trim_matches('"').trim_matches('\'') {
            "true" => show = true,
            "false" => show = false,
            _ => {}
        }
    }
    show
}

pub fn cards_from_rows(rows: Vec<Row>, show_content: bool) -> Vec<Card> {
    // List() отдаёт по возрастанию id; показываем новые сверху.
    // body в Card не попадает. Без show_content summary пустой у всех; private — как is_private (для ui).
    let mut v: Vec<Card> = rows
        .into_iter()
        .map(|(_, app, _, summary, _body, _, _)| {
            let private = is_private(&app);
            let summary = if show_content && !private { summary } else { String::new() };
            Card { app, summary, private }
        })
        .collect();
    v.reverse();
    v
}

/// Поток: держит актуальный список; `push` вызывается при каждом изменении. Не возвращается.
pub fn watch_notifications(mut push: impl FnMut(Vec<Card>)) {
    loop {
        let r = (|| -> zbus::Result<()> {
            let c = Connection::session()?;
            let p = Proxy::new(&c, "org.n9.Notifications1", "/org/n9/Notifications", "org.n9.Notifications1")?;
            let sig = p.receive_signal("Changed")?;
            let list = |p: &Proxy| -> zbus::Result<Vec<Card>> {
                let rows: Vec<Row> = p.call("List", &())?;
                Ok(cards_from_rows(rows, lock_show_content()))
            };
            push(list(&p)?);
            for _ in sig {
                push(list(&p)?);
            }
            Ok(())
        })();
        let _ = r; // сервиса нет — молча пробуем позже
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(seat: &str, typ: &str, state: &str, class: &str) -> Cand {
        Cand { seat: seat.into(), typ: typ.into(), state: state.into(), class: class.into() }
    }

    #[test]
    fn pick_prefers_user_over_greeter() {
        let c = vec![
            cand("seat0", "wayland", "active", "greeter"),
            cand("seat0", "wayland", "active", "user"),
            cand("seat0", "tty", "closing", "user"),
        ];
        assert_eq!(pick_session(&c), Some(1));
        let c = vec![cand("seat0", "x11", "active", "user"), cand("", "tty", "active", "user"), cand("seat0", "tty", "online", "user")];
        assert_eq!(pick_session(&c), None);
        assert_eq!(pick_session(&[cand("seat0", "tty", "active", "greeter")]), Some(0));
    }

    #[test]
    fn privacy() {
        assert!(is_private("Telegram"));
        assert!(is_private("n9-sms"));
        assert!(is_private("Сообщения"));
        assert!(!is_private("Календарь"));
    }

    #[test]
    fn app_label_names() {
        assert_eq!(app_label("n9-sms"), "Сообщения");
        assert_eq!(app_label("n9-dialer"), "Телефон");
        assert_eq!(app_label(""), "Приложение");
        assert_eq!(app_label("Календарь"), "Календарь");
        assert_eq!(app_label("n9-files"), "Files");
        assert_eq!(app_label("org.n9.gallery"), "Gallery");
        assert_eq!(app_label("org.foo.n9-maps"), "Maps");
        assert_eq!(app_label("org.gnome.Nautilus"), "Nautilus");
    }

    fn sample_rows() -> Vec<Row> {
        vec![
            (1, "n9-sms".into(), "".into(), "Секрет".into(), "тело".into(), vec![], 0),
            (2, "Календарь".into(), "".into(), "Встреча в 10".into(), "".into(), vec![], 0),
        ]
    }

    #[test]
    fn private_text_dropped_and_newest_first() {
        let c = cards_from_rows(sample_rows(), true);
        assert_eq!(c[0].app, "Календарь");
        assert_eq!(c[0].summary, "Встреча в 10");
        assert!(!c[0].private);
        assert!(c[1].private && c[1].summary.is_empty());
    }

    #[test]
    fn show_content_false_clears_summary() {
        let c = cards_from_rows(sample_rows(), false);
        assert_eq!(c[0].app, "Календарь");
        assert!(c[0].summary.is_empty(), "Календарь");
        assert!(!c[0].private);
        assert!(c[1].private && c[1].summary.is_empty());
    }

    #[test]
    fn parse_show_content_flag() {
        assert!(!parse_show_content(""));
        assert!(!parse_show_content("show_content = false\n"));
        assert!(parse_show_content("# show_content = true\nshow_content = true\n"));
        assert!(!parse_show_content("show_content = true\nshow_content = false\n"));
        assert!(!parse_show_content("other = true\n"));
        assert!(parse_show_content("show_content=true"));
    }
}
