//! D-Bus `org.n9os.AppManager` @ `/org/n9os/AppManager` (сессионная шина).
//!
//! Методы не ждут главный цикл: читают снимок состояния и ставят команду в очередь.
//! Так обработчик D-Bus никогда не блокируется на главном потоке (а тот шлёт сигналы
//! через ту же шину — взаимная блокировка исключена).
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use zbus::object_server::SignalEmitter;

pub const NAME: &str = "org.n9os.AppManager";
pub const PATH: &str = "/org/n9os/AppManager";
pub const IFACE: &str = "org.n9os.AppManager";

#[derive(Debug)]
pub enum Msg {
    Foreground(String),
    Ready(String),
    Activate(String),
    Launch(String),
    Kill(String),
    /// Композитор просит окно процесса закрыться: разморозить его приложение и не морозить.
    ClosingPid(i32),
    Pressure,
    /// Экран включился/погас (свойство `ScreenOn` у org.n9.Power1).
    Screen(bool),
    Quit,
}

/// Строка снимка: (id, состояние, scope-юнит, память в байтах).
pub type Row = (String, String, String, u64);

#[derive(Default)]
pub struct Shared {
    pub rows: Mutex<Vec<Row>>,
    pub never_touch: Vec<String>,
}

impl Shared {
    fn find(&self, id: &str) -> Option<Row> {
        self.rows.lock().ok()?.iter().find(|r| crate::policy::id_matches(&r.0, id)).cloned()
    }
}

pub struct AppManager {
    pub tx: Mutex<Sender<Msg>>,
    pub shared: Arc<Shared>,
}

impl AppManager {
    fn send(&self, m: Msg) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(m);
        }
    }
}

#[zbus::interface(name = "org.n9os.AppManager")]
impl AppManager {
    /// Все приложения в app.slice: (id, состояние, scope, память).
    /// Состояния: foreground, background, frozen, warm, warm-frozen, killing.
    fn list(&self) -> Vec<Row> {
        self.shared.rows.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// Показать/запустить: запущенное — разморозить (окно показывает оболочка),
    /// иначе запустить по .desktop. Ответ: "running" | "warm" | "starting" | "unknown".
    fn launch(&self, app_id: String) -> String {
        let ans = match self.shared.find(&app_id) {
            Some(r) if r.1.starts_with("warm") => "warm",
            Some(_) => "running",
            None if crate::desktop::find(&app_id).is_some() => "starting",
            None => "unknown",
        };
        if ans != "unknown" {
            self.send(Msg::Launch(app_id));
        }
        ans.into()
    }

    /// Оболочка сейчас покажет окно этого приложения: разморозить, снять «тёплость». Не запускает.
    fn activate(&self, app_id: String) -> bool {
        let known = self.shared.find(&app_id).is_some();
        self.send(Msg::Activate(app_id));
        known
    }

    /// Завершить (SIGTERM, через таймаут SIGKILL). Телефонию не трогает.
    fn kill(&self, app_id: String) -> bool {
        if crate::policy::listed(&self.shared.never_touch, &app_id) || self.shared.find(&app_id).is_none() {
            return false;
        }
        self.send(Msg::Kill(app_id));
        true
    }

    /// Композитор: окну процесса `pid` отправлен close. Разморозить его приложение и
    /// не морозить, пока оно закрывается (иначе замороженное не прочтёт close).
    fn closing_pid(&self, pid: i32) {
        if pid > 0 {
            self.send(Msg::ClosingPid(pid));
        }
    }

    /// Оболочка: app_id переднего окна ("" — домашний экран).
    fn foreground(&self, app_id: String) {
        self.send(Msg::Foreground(app_id));
    }

    /// Оболочка: у предзапущенного приложения появилось (скрытое) окно — первый кадр есть.
    fn prelaunch_ready(&self, app_id: String) {
        self.send(Msg::Ready(app_id));
    }

    /// Смена состояния приложения (те же строки, что в List, плюс "gone").
    #[zbus(signal)]
    async fn state_changed(emitter: &SignalEmitter<'_>, app_id: &str, state: &str) -> zbus::Result<()>;
}
