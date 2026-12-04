//! Уведомления: тумблер «Не беспокоить» и список «показывать».
//! DoNotDisturb — свойство демона на сессионной шине. Файл — только заглушённые id,
//! флаг демона им не заменяется. Демо и N9_DUMP шину не открывают и файл не пишут.
//! Хром рисуют виджеты (`theme::live`). Кружок — `theme::ORANGE`, не `live()`.

use crate::apps;
use crate::nav::Effect;
use crate::theme;
use crate::widgets::{Canvas, Row};
use std::sync::atomic::{AtomicUsize, Ordering};

const DEST: &str = "org.n9.Notifications1";
const PATH: &str = "/org/n9/Notifications";
const IFACE: &str = "org.n9.Notifications1";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const SERVICE_DOWN: &str = "Служба не отвечает";
const EMPTY_PHRASE: &str = "Нет приложений";

static SESSION_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
static FILE_WRITES: AtomicUsize = AtomicUsize::new(0);

fn session_attempts() -> usize {
    SESSION_ATTEMPTS.load(Ordering::SeqCst)
}

fn file_writes() -> usize {
    FILE_WRITES.load(Ordering::SeqCst)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Main,
    Empty,
    Long,
}

#[derive(Clone, Copy)]
enum ZoneKind {
    Dnd,
    App(usize),
}

struct Zone {
    y0: f32,
    y1: f32,
    kind: ZoneKind,
}

struct NotifyApp {
    id: String,
    name: String,
    /// true — уведомления приложения показываются (id нет в файле).
    shown: bool,
}

pub struct NotifyPage {
    apps: Vec<NotifyApp>,
    dnd: bool,
    view: View,
    status: String,
    zones: Vec<Zone>,
    live: bool,
}

impl NotifyPage {
    pub fn demo() -> Self {
        Self {
            apps: demo_apps(),
            dnd: false,
            view: View::Main,
            status: String::new(),
            zones: Vec::new(),
            live: false,
        }
    }

    pub fn live() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::demo();
        }
        let mut page = Self {
            apps: load_live_apps(),
            dnd: false,
            view: View::Main,
            status: String::new(),
            zones: Vec::new(),
            live: true,
        };
        match read_dnd() {
            Ok(v) => page.dnd = v,
            Err(_) => page.status = SERVICE_DOWN.to_string(),
        }
        page
    }

    /// `"main"` — короткие имена в демо, живой список иначе.
    /// `"empty"` — нет приложений, «Не беспокоить» выключен, шину не трогает.
    /// `"long"` — одно имя ≥ 70 знаков. Неизвестное не меняет экран.
    pub fn show(&mut self, view: &str) {
        self.zones.clear();
        match view {
            "empty" => {
                self.view = View::Empty;
                self.dnd = false;
                self.status.clear();
                self.apps.clear();
            }
            "long" => {
                self.view = View::Long;
                self.status.clear();
                self.apps = vec![NotifyApp {
                    id: "long-app".into(),
                    name: long_ru_name(),
                    shown: true,
                }];
            }
            "main" => {
                self.view = View::Main;
                self.status.clear();
                if self.live && crate::nav::mutations_allowed() {
                    self.apps = load_live_apps();
                    self.pull_dnd();
                } else {
                    self.dnd = false;
                    self.apps = demo_apps();
                }
            }
            _ => {}
        }
    }

    pub fn title(&self) -> String {
        "Уведомления".into()
    }

    pub fn on_back(&mut self) -> bool {
        false
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        let mut zones = Vec::new();
        let mut y = 0.0;
        let status = self.status.clone();
        let y0 = y;
        y += c.toggle(y, &dnd_row(&status), self.dnd);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::Dnd });
        if self.view == View::Empty {
            y += c.empty(y, EMPTY_PHRASE);
            self.zones = zones;
            return y;
        }
        y += c.section(y, "Приложения");
        let rows: Vec<(String, bool)> = self.apps.iter().map(|a| (a.name.clone(), a.shown)).collect();
        for (i, (name, shown)) in rows.iter().enumerate() {
            let y0 = y;
            y += c.toggle(
                y,
                &Row {
                    icon_bg: theme::ORANGE,
                    glyph: theme::APPS,
                    title: name,
                    subtitle: Some("показывать"),
                    trailing: None,
                    chevron: false,
                },
                *shown,
            );
            zones.push(Zone { y0, y1: y, kind: ZoneKind::App(i) });
        }
        self.zones = zones;
        y
    }

    pub fn on_press(&mut self, x: f32, y: f32) -> bool {
        let _ = (x, y);
        false
    }

    pub fn on_drag(&mut self, x: f32, y: f32) {
        let _ = (x, y);
    }

    pub fn on_release(&mut self) {}

    pub fn on_tap(&mut self, _x: f32, content_y: f32) -> Effect {
        if !content_y.is_finite() || content_y < 0.0 {
            return Effect::None;
        }
        match self.hit(content_y) {
            Some(ZoneKind::Dnd) => self.toggle_dnd(),
            Some(ZoneKind::App(i)) => self.toggle_shown(i),
            None => {}
        }
        Effect::None
    }

    pub fn wants_keyboard(&self) -> bool {
        false
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, text: &str) {
        let _ = text;
    }

    pub fn preedit_text(&mut self, text: &str) {
        let _ = text;
    }

    pub fn delete_surrounding(&mut self, before: usize, after: usize) {
        let _ = (before, after);
    }

    pub fn summary(&self) -> String {
        if self.dnd {
            "Не беспокоить".into()
        } else {
            "Включены".into()
        }
    }

    pub fn refresh(&mut self) {
        if !self.live || !crate::nav::mutations_allowed() || self.view != View::Main {
            return;
        }
        self.apps = load_live_apps();
        self.pull_dnd();
    }

    fn pull_dnd(&mut self) {
        match read_dnd() {
            Ok(v) => {
                self.dnd = v;
                if self.status == SERVICE_DOWN {
                    self.status.clear();
                }
            }
            Err(_) => self.status = SERVICE_DOWN.to_string(),
        }
    }

    fn toggle_dnd(&mut self) {
        let next = !self.dnd;
        if self.live && crate::nav::mutations_allowed() {
            match write_dnd(next) {
                Ok(()) => {
                    self.dnd = next;
                    self.status.clear();
                }
                Err(_) => self.status = SERVICE_DOWN.to_string(),
            }
            return;
        }
        self.dnd = next;
        self.status.clear();
    }

    fn toggle_shown(&mut self, index: usize) {
        let Some(app) = self.apps.get(index) else { return };
        let id = app.id.clone();
        let shown = !app.shown;
        if self.live && crate::nav::mutations_allowed() {
            let mut muted = read_muted();
            if shown {
                muted.retain(|m| m != &id);
            } else if !muted.iter().any(|m| m == &id) {
                muted.push(id);
            }
            if write_muted(&muted).is_err() {
                return;
            }
        }
        if let Some(app) = self.apps.get_mut(index) {
            app.shown = shown;
        }
    }

    fn hit(&self, y: f32) -> Option<ZoneKind> {
        self.zones.iter().find(|z| y >= z.y0 && y < z.y1).map(|z| z.kind)
    }
}

/// Кружок не проходит через `theme::live`: оранжевый остаётся оранжевым и в тёмной теме.
fn dnd_row(status: &str) -> Row<'_> {
    Row {
        icon_bg: theme::ORANGE,
        glyph: theme::INFO,
        title: "Не беспокоить",
        subtitle: if status.is_empty() { None } else { Some(status) },
        trailing: None,
        chevron: false,
    }
}

fn demo_apps() -> Vec<NotifyApp> {
    vec![
        NotifyApp { id: "n9-dialer".into(), name: "Телефон".into(), shown: true },
        NotifyApp { id: "n9-sms".into(), name: "Сообщения".into(), shown: true },
    ]
}

fn long_ru_name() -> String {
    "ОченьДлинноеИмяПриложенияУведомленийКотороеНеПомещаетсяВСтрокуНастроекИОбрезается".into()
}

fn load_live_apps() -> Vec<NotifyApp> {
    let muted = read_muted();
    apps::load_apps()
        .into_iter()
        .map(|a| {
            let shown = !muted.iter().any(|m| m == &a.id);
            NotifyApp { id: a.id, name: a.name, shown }
        })
        .collect()
}

fn config_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("N9_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return std::path::PathBuf::from(dir);
    }
    let mut p = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
    p.push(".config");
    p.push("n9");
    p
}

fn mute_path() -> std::path::PathBuf {
    config_dir().join("notify-apps")
}

/// Пустой или отсутствующий файл — никто не заглушён. По одному id на строку.
fn read_muted() -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(mute_path()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let id = line.trim();
        if id.is_empty() || out.iter().any(|s: &String| s == id) {
            continue;
        }
        out.push(id.to_string());
    }
    out
}

fn write_muted(ids: &[String]) -> Result<(), String> {
    FILE_WRITES.fetch_add(1, Ordering::SeqCst);
    if !crate::nav::mutations_allowed() {
        return Err("демо".into());
    }
    let dir = config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut body = String::new();
    for id in ids {
        if id.is_empty() {
            continue;
        }
        body.push_str(id);
        body.push('\n');
    }
    std::fs::write(mute_path(), body).map_err(|e| e.to_string())
}

fn read_dnd() -> Result<bool, String> {
    SESSION_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
    if !crate::nav::mutations_allowed() {
        return Err("демо".into());
    }
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    let msg = conn
        .call_method(Some(DEST), PATH, Some(PROPS), "Get", &(IFACE, "DoNotDisturb"))
        .map_err(|e| e.to_string())?;
    let v: zbus::zvariant::OwnedValue = msg.body().deserialize().map_err(|e| e.to_string())?;
    bool::try_from(v).map_err(|e| e.to_string())
}

fn write_dnd(on: bool) -> Result<(), String> {
    SESSION_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
    if !crate::nav::mutations_allowed() {
        return Err("демо".into());
    }
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    let value = zbus::zvariant::Value::from(on);
    conn.call_method(Some(DEST), PATH, Some(PROPS), "Set", &(IFACE, "DoNotDisturb", value))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_demo_does_not_open_bus() {
        let bus = session_attempts();
        let files = file_writes();
        let mut page = NotifyPage::demo();
        page.show("empty");
        page.refresh();
        assert!(!page.dnd);
        assert!(page.apps.is_empty());
        page.toggle_dnd();
        assert_eq!(page.view, View::Empty);
        assert!(!page.status.contains("недоступно"));
        assert_eq!(EMPTY_PHRASE, "Нет приложений");
        page.show("main");
        assert!(!page.dnd);
        assert!(page.apps.iter().any(|a| a.name == "Телефон"));
        assert!(page.apps.iter().any(|a| a.name == "Сообщения"));
        assert!((2..=3).contains(&page.apps.len()));
        page.toggle_shown(0);
        assert_eq!(session_attempts(), bus);
        assert_eq!(file_writes(), files);
        page.show("long");
        assert!(page.apps.iter().any(|a| a.name.chars().count() >= 70));
        assert!(!page.wants_keyboard());
        assert!(!page.keyboard_secret());
        assert_eq!(page.summary(), "Включены");
    }
}
