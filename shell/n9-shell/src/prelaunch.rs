// Предзапуск (C29), часть оболочки: только исполнение. Политику (кого, когда, заморозка,
// выгрузка) ведёт демон n9-appd (org.n9os.AppManager). Без демона здесь ничего не происходит:
// «тёплых» окон нет, вызовы D-Bus молча падают в фоновом потоке.
//
// Композитор отдаёт скрытые предзапущенные окна в zwlr-foreign-toplevel с app_id
// `n9-prelaunch:<app_id>`. Здесь такие окна помечаются `hidden` (их не видно в задачах,
// `launch::running` их пропускает). Нажатие на значок активирует «тёплое» окно тем же
// `Action::ActivateTop` — композитор раскрывает его, app_id приходит уже без префикса.
use crate::ui::Top;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

/// Контракт с n9-comp/src/prelaunch.rs.
pub const PREFIX: &str = "n9-prelaunch:";
const DEST: &str = "org.n9os.AppManager";
const PATH: &str = "/org/n9os/AppManager";

/// Событие AppId от композитора. Префикс прячет окно; снятие префикса (показ) — открывает.
pub fn on_app_id(info: &mut Top, app_id: String) {
    let was = info.app_id.starts_with(PREFIX);
    let now = app_id.starts_with(PREFIX);
    if now {
        info.hidden = true;
    } else if was {
        info.hidden = false;
    }
    info.app_id = app_id;
}

/// Те же окна, но «тёплые» видны (без префикса), а прочие спрятаны. Индексы совпадают с `tops`:
/// `launch::running(app, &warm_view(tops))` даёт индекс тёплого окна приложения.
pub fn warm_view(tops: &[Top]) -> Vec<Top> {
    tops.iter()
        .map(|t| match t.app_id.strip_prefix(PREFIX) {
            Some(a) => Top { app_id: a.to_string(), hidden: false, ..t.clone() },
            None => Top { hidden: true, ..t.clone() },
        })
        .collect()
}

/// app_id переднего окна: активное, не свёрнутое, не скрытое. Пусто — домашний экран.
pub fn foreground(tops: &[Top]) -> String {
    tops.iter()
        .filter(|t| t.activated && !t.minimized && !t.hidden && !t.app_id.starts_with(PREFIX))
        .max_by_key(|t| t.seq)
        .map(|t| t.app_id.clone())
        .unwrap_or_default()
}

/// Что сообщить демону после смены списка окон.
#[derive(Default, Debug)]
pub struct Tracker {
    fg: Option<String>,
    ready: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum Msg {
    Foreground(String),
    Ready(String),
    Activate(String),
}

impl Tracker {
    pub fn update(&mut self, tops: &[Top]) -> Vec<Msg> {
        let mut out = Vec::new();
        let fg = foreground(tops);
        if self.fg.as_deref() != Some(fg.as_str()) {
            self.fg = Some(fg.clone());
            out.push(Msg::Foreground(fg));
        }
        let warm: Vec<String> = tops.iter().filter_map(|t| t.app_id.strip_prefix(PREFIX)).filter(|a| !a.is_empty()).map(str::to_string).collect();
        for a in &warm {
            if !self.ready.contains(a) {
                self.ready.push(a.clone());
                out.push(Msg::Ready(a.clone()));
            }
        }
        // Тёплое окно исчезло (показано или закрыто): при следующем предзапуске сообщить снова.
        self.ready.retain(|a| warm.contains(a));
        out
    }
}

fn worker() -> Option<&'static Mutex<Sender<Msg>>> {
    static TX: OnceLock<Option<Mutex<Sender<Msg>>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = channel::<Msg>();
        std::thread::Builder::new()
            .name("appd".into())
            .spawn(move || {
                let mut conn: Option<zbus::blocking::Connection> = None;
                for m in rx {
                    if conn.is_none() {
                        conn = zbus::blocking::Connection::session().ok();
                    }
                    let Some(c) = &conn else { continue };
                    let (method, arg) = match &m {
                        Msg::Foreground(a) => ("Foreground", a),
                        Msg::Ready(a) => ("PrelaunchReady", a),
                        Msg::Activate(a) => ("Activate", a),
                    };
                    // Нет демона — ServiceUnknown сразу, без автозапуска и без ожидания.
                    let _ = c.call_method(Some(DEST), PATH, Some(DEST), method, &(arg.as_str(),));
                }
            })
            .ok()?;
        Some(Mutex::new(tx))
    })
    .as_ref()
}

fn send(m: Msg) {
    if let Some(tx) = worker() {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(m);
        }
    }
}

/// После каждой синхронизации окон (main.rs `sync_tops`).
pub fn on_tops(tops: &[Top]) {
    static TR: Mutex<Option<Tracker>> = Mutex::new(None);
    let msgs = match TR.lock() {
        Ok(mut g) => g.get_or_insert_with(Tracker::default).update(tops),
        Err(_) => return,
    };
    for m in msgs {
        send(m);
    }
}

/// Оболочка активирует окно (значок, задачи): демону — разморозить, снять «тёплость» (не запускает).
pub fn on_activate(app_id: &str) {
    let a = app_id.strip_prefix(PREFIX).unwrap_or(app_id);
    if !a.is_empty() {
        send(Msg::Activate(a.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top(id: u64, app: &str) -> Top {
        Top { id, seq: id, title: app.into(), app_id: app.into(), ..Default::default() }
    }

    #[test]
    fn prefix_hides_and_unprefix_shows_forever() {
        let mut t = top(1, "");
        on_app_id(&mut t, "n9-prelaunch:org.kde.kalk".into());
        assert!(t.hidden);
        on_app_id(&mut t, "org.kde.kalk".into());
        assert!(!t.hidden, "показанное окно — обычное");
        // Закрываемое (CloseTop ставит hidden) не открывается от повторного AppId без префикса.
        t.hidden = true;
        on_app_id(&mut t, "org.kde.kalk".into());
        assert!(t.hidden);
    }

    #[test]
    fn warm_view_keeps_indices() {
        let mut tops = vec![top(1, "firefox"), top(2, "n9-prelaunch:kalk")];
        tops[1].hidden = true;
        let v = warm_view(&tops);
        assert_eq!(v.len(), 2);
        assert!(v[0].hidden);
        assert!(!v[1].hidden);
        assert_eq!(v[1].app_id, "kalk");
    }

    #[test]
    fn foreground_skips_hidden_and_minimized() {
        let mut tops = vec![top(1, "firefox"), top(2, "n9-prelaunch:kalk")];
        assert_eq!(foreground(&tops), "");
        tops[0].activated = true;
        assert_eq!(foreground(&tops), "firefox");
        tops[0].minimized = true;
        assert_eq!(foreground(&tops), "");
        tops[1].activated = true;
        assert_eq!(foreground(&tops), "", "тёплое окно — не передний план");
    }

    #[test]
    fn tracker_reports_changes_once() {
        let mut tr = Tracker::default();
        let mut tops = vec![top(1, "n9-prelaunch:kalk")];
        assert_eq!(tr.update(&tops), vec![Msg::Foreground(String::new()), Msg::Ready("kalk".into())]);
        assert!(tr.update(&tops).is_empty());
        tops[0].app_id = "kalk".into();
        tops[0].activated = true;
        assert_eq!(tr.update(&tops), vec![Msg::Foreground("kalk".into())]);
        tops[0].app_id = "n9-prelaunch:kalk".into();
        tops[0].activated = false;
        let m = tr.update(&tops);
        assert!(m.contains(&Msg::Ready("kalk".into())), "новый предзапуск после закрытия");
    }
}
