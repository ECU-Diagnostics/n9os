//! Страница «Приложения»: список, карточка, приложения по умолчанию.
//! Удаления нет. Запись mimeapps — только в пользовательский файл и только если можно менять систему.

use crate::apps::{self, DesktopApp};
use crate::nav::Effect;
use crate::theme;
use crate::widgets::{Canvas, Row};

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    List,
    Defaults,
    Pick(Cat),
    Card,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fixture {
    None,
    Long,
    Empty,
    DefaultsEmpty,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cat {
    Browser,
    Phone,
    Sms,
}

impl Cat {
    fn mimes(self) -> &'static [&'static str] {
        match self {
            Cat::Browser => &["x-scheme-handler/http", "x-scheme-handler/https"],
            Cat::Phone => &["x-scheme-handler/tel"],
            Cat::Sms => &["x-scheme-handler/sms"],
        }
    }

    fn title(self) -> &'static str {
        match self {
            Cat::Browser => "Браузер",
            Cat::Phone => "Телефон",
            Cat::Sms => "Сообщения",
        }
    }

    fn glyph(self) -> char {
        match self {
            Cat::Browser => theme::SEARCH,
            Cat::Phone => theme::PHONE,
            Cat::Sms => theme::INFO,
        }
    }

    fn bg(self) -> [u8; 3] {
        match self {
            Cat::Browser => theme::BLUE,
            Cat::Phone => theme::GREEN,
            Cat::Sms => theme::TEAL,
        }
    }
}

#[derive(Clone, Copy)]
enum ZoneKind {
    Defaults,
    App(usize),
    Cat(Cat),
    Pick(usize),
}

struct Zone {
    y0: f32,
    y1: f32,
    kind: ZoneKind,
}

pub struct AppsPage {
    apps: Vec<DesktopApp>,
    view: View,
    selected: usize,
    handlers: Vec<(String, String)>,
    zones: Vec<Zone>,
    live: bool,
    fixture: Fixture,
}

impl AppsPage {
    pub fn demo() -> Self {
        Self {
            apps: demo_apps(),
            view: View::List,
            selected: 0,
            handlers: demo_handlers(),
            zones: Vec::new(),
            live: false,
            fixture: Fixture::None,
        }
    }

    pub fn live() -> Self {
        if demo_mode() {
            return Self::demo();
        }
        Self {
            apps: apps::load_apps(),
            view: View::List,
            selected: 0,
            handlers: apps::read_user_defaults(),
            zones: Vec::new(),
            live: true,
            fixture: Fixture::None,
        }
    }

    /// `"list"` — список, `"defaults"` — браузер/телефон/сообщения, `"detail"`/`"card"` — карточка.
    /// `"long"` — имя ≥ 70 знаков в ряду. `"empty"` — «Приложений нет».
    /// `"defaults-empty"` — схемы без выбранного обработчика.
    pub fn show(&mut self, view: &str) {
        self.zones.clear();
        match view {
            "list" => {
                self.fixture = Fixture::None;
                self.view = View::List;
            }
            "defaults" => {
                self.fixture = Fixture::None;
                self.view = View::Defaults;
            }
            "long" => {
                self.fixture = Fixture::Long;
                self.view = View::List;
            }
            "empty" => {
                self.fixture = Fixture::Empty;
                self.view = View::List;
            }
            "defaults-empty" => {
                self.fixture = Fixture::DefaultsEmpty;
                self.view = View::Defaults;
            }
            "detail" | "card" => {
                self.fixture = Fixture::None;
                if self.selected >= self.apps.len() {
                    self.selected = 0;
                }
                self.view = View::Card;
            }
            _ => {}
        }
    }

    pub fn title(&self) -> String {
        match self.view {
            View::List => "Приложения".into(),
            View::Defaults => "По умолчанию".into(),
            View::Pick(cat) => cat.title().into(),
            View::Card => self
                .apps
                .get(self.selected)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Приложение".into()),
        }
    }

    pub fn on_back(&mut self) -> bool {
        self.zones.clear();
        self.fixture = Fixture::None;
        match self.view {
            View::List => false,
            View::Defaults | View::Card => {
                self.view = View::List;
                true
            }
            View::Pick(_) => {
                self.view = View::Defaults;
                true
            }
        }
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        match self.view {
            View::List => self.draw_list(c),
            View::Defaults => self.draw_defaults(c),
            View::Pick(_) => self.draw_pick(c),
            View::Card => self.draw_card(c),
        }
    }

    fn draw_list(&mut self, c: &mut Canvas) -> f32 {
        let names = self.list_rows();
        let mut zones = Vec::new();
        let mut y = 0.0;
        let y0 = y;
        y += c.row(
            y,
            &Row {
                icon_bg: theme::BLUE,
                glyph: theme::APPS,
                title: "По умолчанию",
                subtitle: Some("Браузер, телефон, сообщения"),
                trailing: None,
                chevron: true,
            },
        );
        zones.push(Zone { y0, y1: y, kind: ZoneKind::Defaults });
        y += c.section(y, "Установленные");
        if names.is_empty() {
            y += c.empty(y, self.list_empty_phrase());
        }
        for (i, (name, id)) in names.iter().enumerate() {
            let y0 = y;
            y += c.row(
                y,
                &Row {
                    icon_bg: theme::BLUE,
                    glyph: theme::APPS,
                    title: name,
                    subtitle: Some(id),
                    trailing: None,
                    chevron: true,
                },
            );
            zones.push(Zone { y0, y1: y, kind: ZoneKind::App(i) });
        }
        self.zones = zones;
        y
    }

    fn draw_defaults(&mut self, c: &mut Canvas) -> f32 {
        if self.fixture == Fixture::DefaultsEmpty {
            return self.draw_defaults_empty(c);
        }
        let rows = [
            (Cat::Browser, self.current_label(Cat::Browser)),
            (Cat::Phone, self.current_label(Cat::Phone)),
            (Cat::Sms, self.current_label(Cat::Sms)),
        ];
        let mut zones = Vec::new();
        let mut y = 0.0;
        for (cat, label) in &rows {
            let y0 = y;
            y += c.row(
                y,
                &Row {
                    icon_bg: cat.bg(),
                    glyph: cat.glyph(),
                    title: cat.title(),
                    subtitle: Some(label),
                    trailing: None,
                    chevron: true,
                },
            );
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Cat(*cat) });
        }
        y += c.paragraph(y, "Выбор записывается в mimeapps.list, раздел приложений по умолчанию");
        self.zones = zones;
        y
    }

    fn draw_pick(&mut self, c: &mut Canvas) -> f32 {
        let View::Pick(cat) = self.view else {
            self.zones.clear();
            return 0.0;
        };
        let current = self.current_stem(cat);
        let rows: Vec<(usize, String, String, bool)> = apps::suitable_indices(&self.apps, cat.mimes())
            .into_iter()
            .filter_map(|i| {
                let app = self.apps.get(i)?;
                Some((i, app.name.clone(), app.id.clone(), app.id == current))
            })
            .collect();
        let mut zones = Vec::new();
        let mut y = 0.0;
        if rows.is_empty() {
            y += c.empty(y, "Приложения не найдены");
        }
        for (i, name, id, sel) in &rows {
            let mark = if *sel { Some("✓") } else { None };
            let y0 = y;
            y += c.row(
                y,
                &Row {
                    icon_bg: cat.bg(),
                    glyph: cat.glyph(),
                    title: name,
                    subtitle: Some(id),
                    trailing: mark,
                    chevron: false,
                },
            );
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Pick(*i) });
        }
        self.zones = zones;
        y
    }

    fn draw_card(&mut self, c: &mut Canvas) -> f32 {
        self.zones.clear();
        let Some(app) = self.apps.get(self.selected) else {
            return c.empty(0.0, "Приложения не найдены");
        };
        let name = app.name.clone();
        let id = app.id.clone();
        let exec = app.exec.clone();
        let icon = app.icon.clone();
        let mut y = 0.0;
        y += c.row(
            y,
            &Row {
                icon_bg: theme::BLUE,
                glyph: theme::APPS,
                title: &name,
                subtitle: Some(&id),
                trailing: None,
                chevron: false,
            },
        );
        y += c.kv(y, "Имя", &name);
        y += c.kv(y, "Файл", &id);
        y += c.kv(y, "Запуск", &exec);
        y += c.kv(y, "Значок", &icon);
        y += c.paragraph(y, "Удаление приложений отключено");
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

    pub fn on_tap(&mut self, x: f32, content_y: f32) -> Effect {
        let _ = x;
        if !content_y.is_finite() || content_y < 0.0 {
            return Effect::None;
        }
        let kind = self.hit(content_y);
        match kind {
            Some(ZoneKind::Defaults) => {
                self.fixture = Fixture::None;
                self.view = View::Defaults;
            }
            Some(ZoneKind::App(i)) if i < self.apps.len() => {
                self.fixture = Fixture::None;
                self.selected = i;
                self.view = View::Card;
            }
            Some(ZoneKind::Cat(cat)) => {
                self.fixture = Fixture::None;
                self.view = View::Pick(cat);
            }
            Some(ZoneKind::Pick(i)) => self.choose(i),
            _ => {}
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
        if self.apps.is_empty() {
            "Установленные".into()
        } else {
            apps::apps_count_label(self.apps.len())
        }
    }

    pub fn refresh(&mut self) {
        if self.live && !demo_mode() {
            let sel = self.apps.get(self.selected).map(|a| a.id.clone());
            self.apps = apps::load_apps();
            self.handlers = apps::read_user_defaults();
            if let Some(id) = sel {
                if let Some(i) = self.apps.iter().position(|a| a.id == id) {
                    self.selected = i;
                } else {
                    self.selected = 0;
                    if matches!(self.view, View::Card) {
                        self.view = View::List;
                    }
                }
            }
        }
    }

    fn hit(&self, y: f32) -> Option<ZoneKind> {
        self.zones.iter().find(|z| y >= z.y0 && y < z.y1).map(|z| z.kind)
    }

    fn current_stem(&self, cat: Cat) -> String {
        for &mime in cat.mimes() {
            if let Some((_, value)) = self.handlers.iter().find(|(k, _)| k == mime) {
                let id = apps::desktop_stem(value);
                if !id.is_empty() {
                    return id.to_string();
                }
            }
        }
        String::new()
    }

    fn current_label(&self, cat: Cat) -> String {
        let id = self.current_stem(cat);
        if id.is_empty() {
            return "Не выбрано".into();
        }
        self.apps.iter().find(|a| a.id == id).map(|a| a.name.clone()).unwrap_or(id)
    }

    fn choose(&mut self, index: usize) {
        let View::Pick(cat) = self.view else { return };
        let Some(id) = self.apps.get(index).map(|a| a.id.clone()) else { return };
        let value = apps::format_desktop_id(&id);
        let mut owned = Vec::new();
        for &mime in cat.mimes() {
            apps::upsert_pair(&mut self.handlers, mime, &value);
            owned.push((mime, value.clone()));
        }
        if crate::nav::mutations_allowed() {
            let refs: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let _ = apps::write_user_defaults(&refs);
        }
        self.view = View::Defaults;
        self.zones.clear();
    }

    fn list_rows(&self) -> Vec<(String, String)> {
        if self.fixture == Fixture::Empty {
            return Vec::new();
        }
        let mut rows: Vec<(String, String)> = self.apps.iter().map(|a| (a.name.clone(), a.id.clone())).collect();
        if self.fixture == Fixture::Long {
            let name = long_app_name();
            if rows.is_empty() {
                rows.push((name, "long-app".into()));
            } else {
                rows[0].0 = name;
            }
        }
        rows
    }

    fn list_empty_phrase(&self) -> &'static str {
        if self.fixture == Fixture::Empty {
            "Приложений нет"
        } else {
            "Приложения не найдены"
        }
    }

    fn draw_defaults_empty(&mut self, c: &mut Canvas) -> f32 {
        let rows = [
            ("Веб-ссылки (http)", Cat::Browser),
            ("Защищённые ссылки (https)", Cat::Browser),
            ("Звонки (tel)", Cat::Phone),
            ("Сообщения (sms)", Cat::Sms),
        ];
        let mut zones = Vec::new();
        let mut y = 0.0;
        y += c.paragraph(y, "Приложения по умолчанию не выбраны");
        for (scheme, cat) in rows {
            let y0 = y;
            y += c.row(
                y,
                &Row {
                    icon_bg: cat.bg(),
                    glyph: cat.glyph(),
                    title: scheme,
                    subtitle: Some("Не выбрано"),
                    trailing: None,
                    chevron: false,
                },
            );
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Cat(cat) });
        }
        self.zones = zones;
        y
    }
}

fn long_app_name() -> String {
    "ОченьДлинноеИмяПриложенияУведомленийКотороеНеПомещаетсяВСтрокуНастроекИОбрезается".into()
}

fn demo_apps() -> Vec<DesktopApp> {
    vec![
        DesktopApp {
            id: "n9-dialer".into(),
            name: "Телефон".into(),
            exec: "n9-dialer".into(),
            icon: "n9-dialer".into(),
            mimes: vec!["x-scheme-handler/tel".into()],
        },
        DesktopApp {
            id: "n9-sms".into(),
            name: "Сообщения".into(),
            exec: "n9-sms".into(),
            icon: "n9-sms".into(),
            mimes: vec!["x-scheme-handler/sms".into()],
        },
        DesktopApp {
            id: "n9-settings".into(),
            name: "Настройки".into(),
            exec: "n9-settings".into(),
            icon: "preferences-system".into(),
            mimes: Vec::new(),
        },
        DesktopApp {
            id: "firefox".into(),
            name: "Браузер — очень длинное название приложения, которое обрезается в строке".into(),
            exec: "firefox".into(),
            icon: "firefox".into(),
            mimes: vec!["x-scheme-handler/http".into(), "x-scheme-handler/https".into()],
        },
    ]
}

fn demo_handlers() -> Vec<(String, String)> {
    vec![
        ("x-scheme-handler/http".into(), "firefox.desktop;".into()),
        ("x-scheme-handler/https".into(), "firefox.desktop;".into()),
        ("x-scheme-handler/tel".into(), "n9-dialer.desktop;".into()),
        ("x-scheme-handler/sms".into(), "n9-sms.desktop;".into()),
    ]
}

fn demo_mode() -> bool {
    std::env::var_os("N9_DUMP").is_some() || std::env::var_os("N9_DEMO").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_views_and_back() {
        let mut page = AppsPage::demo();
        assert_eq!(page.summary(), "4 приложения");
        assert!(!page.wants_keyboard());
        assert!(!page.keyboard_secret());
        assert!(!page.on_back());
        assert_eq!(page.title(), "Приложения");
        page.show("defaults");
        assert_eq!(page.title(), "По умолчанию");
        assert!(page.on_back());
        assert_eq!(page.title(), "Приложения");
        assert!(!page.on_back());
        page.show("card");
        assert!(page.on_back());
        page.show("list");
        assert!(!page.on_back());
        page.show("defaults");
        page.view = View::Pick(Cat::Phone);
        assert_eq!(page.title(), "Телефон");
        assert!(page.on_back());
        assert_eq!(page.title(), "По умолчанию");
        page.show("nope");
        assert_eq!(page.title(), "По умолчанию");
    }

    #[test]
    fn empty_summary_and_memory_choice() {
        let mut page = AppsPage::demo();
        page.apps.clear();
        assert_eq!(page.summary(), "Установленные");
        page.apps = demo_apps();
        page.view = View::Pick(Cat::Phone);
        let before = page.handlers.clone();
        page.choose(0);
        assert!(page.handlers.iter().any(|(k, v)| k == "x-scheme-handler/tel" && v.contains("n9-dialer")));
        assert!(page.handlers.iter().any(|(k, v)| k == "x-scheme-handler/http" && v.contains("firefox")));
        assert!(matches!(page.view, View::Defaults));
        assert_eq!(
            before.iter().find(|(k, _)| k == "x-scheme-handler/http").map(|(_, v)| v.clone()),
            page.handlers.iter().find(|(k, _)| k == "x-scheme-handler/http").map(|(_, v)| v.clone())
        );
    }

    #[test]
    fn dump_empty_long_and_defaults() {
        let mut page = AppsPage::demo();
        let handlers = page.handlers.clone();
        page.show("empty");
        assert!(page.list_rows().is_empty());
        assert_eq!(page.list_empty_phrase(), "Приложений нет");
        assert!(!page.list_empty_phrase().contains("недоступно"));
        page.show("list");
        assert_eq!(page.list_rows().len(), 4);
        assert_eq!(page.list_empty_phrase(), "Приложения не найдены");
        page.show("long");
        assert!(page.list_rows().iter().any(|(name, _)| name.chars().count() >= 70));
        page.show("defaults-empty");
        assert_eq!(page.title(), "По умолчанию");
        assert_eq!(page.handlers, handlers);
        assert_ne!(page.current_label(Cat::Browser), "Не выбрано");
        page.show("defaults");
        assert_eq!(page.fixture, Fixture::None);
        assert_eq!(page.handlers, handlers);
        assert_ne!(page.current_label(Cat::Phone), "Не выбрано");
    }
}
