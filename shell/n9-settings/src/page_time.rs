//! Дата и время, пояс, язык и раскладки. Клавиатуру рисует n9-keyboard: здесь только text-input-v3.
//! В `/etc` ничего не пишется. `SetTime` со страницы не вызывается.

use crate::datetime_info::{self, DateTimeInfo, KeyboardConfig, LocaleConfig};
use crate::ime;
use crate::nav::Effect;
use crate::theme;
use crate::widgets::{Canvas, Row};

/// Material Icons Round: language, keyboard. Цвета только из `theme`.
const GLYPH_LANG: char = '\u{e894}';
const GLYPH_KEY: char = '\u{e312}';

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    Timezone,
    Language,
    Keyboard,
}

/// Особый список только для дампа. Обычные `"timezone"` / `"keyboard"` его не включают.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TzKind {
    Normal,
    Long,
    Empty,
}

const TZ_EMPTY_PHRASE: &str = "Поясов нет";
const KEYS_EMPTY_PHRASE: &str = "Раскладка не выбрана";
/// В систему ушёл бы этот Area/City, не русская строка.
const LONG_ZONE_ID: &str = "Asia/Yekaterinburg";
const LONG_ZONE_PLACE: &str =
    "Екатеринбург — очень длинное русское имя часового пояса для проверки обрезки строки списка";

#[derive(Clone)]
enum HitKind {
    Ntp,
    OpenTz,
    OpenLang,
    OpenKey,
    Filter,
    Zone(String),
    LangRu,
    LangEn,
    LayoutRu,
    LayoutUs,
}

struct Hit {
    y0: f32,
    y1: f32,
    kind: HitKind,
}

pub struct TimePage {
    info: DateTimeInfo,
    locale: LocaleConfig,
    keys: KeyboardConfig,
    live: bool,
    view: View,
    tz_kind: TzKind,
    /// Кадр без включённых раскладок. Сохранение из него не зовётся.
    keys_blank: bool,
    filter: String,
    preedit: String,
    filter_focus: bool,
    status: String,
    hits: Vec<Hit>,
}

impl TimePage {
    pub fn demo() -> Self {
        Self {
            info: datetime_info::demo_time(),
            locale: datetime_info::parse_locale("lang = \"ru_RU.UTF-8\"\n"),
            keys: datetime_info::parse_keyboard("layouts = [\"ru\", \"us\"]\ncurrent = \"ru\"\n"),
            live: false,
            view: View::Main,
            tz_kind: TzKind::Normal,
            keys_blank: false,
            filter: String::new(),
            preedit: String::new(),
            filter_focus: false,
            status: String::new(),
            hits: Vec::new(),
        }
    }

    pub fn live() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::demo();
        }
        Self {
            info: datetime_info::read_datetime(),
            locale: datetime_info::load_locale(),
            keys: datetime_info::load_keyboard(),
            live: true,
            view: View::Main,
            tz_kind: TzKind::Normal,
            keys_blank: false,
            filter: String::new(),
            preedit: String::new(),
            filter_focus: false,
            status: String::new(),
            hits: Vec::new(),
        }
    }

    /// `"main"` | `"timezone"` | `"language"` | `"keyboard"`.
    /// Дамп: `"timezone-long"`, `"timezone-empty"`, `"keyboard-empty"`. Иное — главный экран.
    pub fn show(&mut self, view: &str) {
        self.tz_kind = TzKind::Normal;
        self.keys_blank = false;
        self.view = match view {
            "timezone" => View::Timezone,
            "timezone-long" => {
                self.tz_kind = TzKind::Long;
                View::Timezone
            }
            "timezone-empty" => {
                self.tz_kind = TzKind::Empty;
                View::Timezone
            }
            "language" => View::Language,
            "keyboard" => View::Keyboard,
            "keyboard-empty" => {
                self.keys_blank = true;
                View::Keyboard
            }
            _ => View::Main,
        };
        self.reset_query();
        self.hits.clear();
    }

    pub fn title(&self) -> String {
        match self.view {
            View::Main => "Дата и время".into(),
            View::Timezone => "Часовой пояс".into(),
            View::Language => "Язык".into(),
            View::Keyboard => "Клавиатура".into(),
        }
    }

    /// Подстраница закрывается на главный экран. С главного — назад по стеку навигации.
    pub fn on_back(&mut self) -> bool {
        if self.view == View::Main {
            return false;
        }
        self.view = View::Main;
        self.tz_kind = TzKind::Normal;
        self.keys_blank = false;
        self.reset_query();
        self.status.clear();
        self.hits.clear();
        true
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        self.hits.clear();
        match self.view {
            View::Main => self.draw_main(c),
            View::Timezone => self.draw_tz(c),
            View::Language => self.draw_lang(c),
            View::Keyboard => self.draw_keys(c),
        }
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
        let kind = self.hits.iter().find(|hit| content_y >= hit.y0 && content_y < hit.y1).map(|hit| hit.kind.clone());
        let Some(kind) = kind else { return Effect::None };
        match kind {
            HitKind::Ntp => self.toggle_ntp(),
            HitKind::OpenTz => self.open_view(View::Timezone),
            HitKind::OpenLang => self.open_view(View::Language),
            HitKind::OpenKey => self.open_view(View::Keyboard),
            HitKind::Filter => self.filter_focus = true,
            HitKind::Zone(tz) => self.apply_tz(&tz),
            HitKind::LangRu => self.apply_lang("ru_RU.UTF-8"),
            HitKind::LangEn => self.apply_lang("en_US.UTF-8"),
            HitKind::LayoutRu => self.apply_layout("ru"),
            HitKind::LayoutUs => self.apply_layout("us"),
        }
        Effect::Dirty
    }

    /// Клавиатура только у поля фильтра на экране пояса.
    pub fn wants_keyboard(&self) -> bool {
        self.view == View::Timezone && self.filter_focus
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, text: &str) {
        if !self.wants_keyboard() {
            return;
        }
        ime::apply_commit(&mut self.filter, text);
        self.preedit.clear();
    }

    pub fn preedit_text(&mut self, text: &str) {
        if self.wants_keyboard() {
            self.preedit = text.to_string();
        }
    }

    pub fn delete_surrounding(&mut self, before: usize, after: usize) {
        if self.wants_keyboard() {
            ime::apply_delete(&mut self.filter, before, after);
        }
    }

    pub fn summary(&self) -> String {
        zone_place(&self.info.timezone).unwrap_or(self.info.timezone.as_str()).to_string()
    }

    pub fn refresh(&mut self) {
        if self.live && crate::nav::mutations_allowed() {
            self.info = datetime_info::read_datetime();
            self.locale = datetime_info::load_locale();
            self.keys = datetime_info::load_keyboard();
        }
    }

    fn draw_main(&mut self, c: &mut Canvas) -> f32 {
        let date = datetime_info::format_time_ru(&self.info.time);
        let ntp = self.info.ntp;
        let tz = zone_place(&self.info.timezone).unwrap_or(self.info.timezone.as_str()).to_string();
        let lang = datetime_info::locale_label(&self.locale.lang).to_string();
        let keys = datetime_info::keyboard_summary(&self.keys);
        let status = self.status.clone();
        let mut y = 0.0;
        y = paint_status(c, y, &status);
        // Полная дата на всю ширину: не kv, чтобы середина не обрезалась.
        y += c.paragraph(y, &date);
        if ntp {
            y += c.row(
                y,
                &Row {
                    icon_bg: theme::TEAL,
                    glyph: theme::SCHEDULE,
                    title: "Время",
                    subtitle: Some("По сети"),
                    trailing: None,
                    chevron: false,
                },
            );
        } else {
            y += c.paragraph(y, "Время задаёт сеть выключена");
        }
        y = self.hit_toggle(
            c,
            y,
            &Row {
                icon_bg: theme::TEAL,
                glyph: theme::SCHEDULE,
                title: "Сеть устанавливает время",
                subtitle: None,
                trailing: None,
                chevron: false,
            },
            ntp,
            HitKind::Ntp,
        );
        y = self.hit_row(
            c,
            y,
            &Row {
                icon_bg: theme::BLUE,
                glyph: theme::SCHEDULE,
                title: "Часовой пояс",
                subtitle: Some(&tz),
                trailing: None,
                chevron: true,
            },
            HitKind::OpenTz,
        );
        y = self.hit_row(
            c,
            y,
            &Row {
                icon_bg: theme::PURPLE,
                glyph: GLYPH_LANG,
                title: "Язык",
                subtitle: Some(&lang),
                trailing: None,
                chevron: true,
            },
            HitKind::OpenLang,
        );
        y = self.hit_row(
            c,
            y,
            &Row {
                icon_bg: theme::ORANGE,
                glyph: GLYPH_KEY,
                title: "Клавиатура",
                subtitle: Some(&keys),
                trailing: None,
                chevron: true,
            },
            HitKind::OpenKey,
        );
        y + 24.0
    }

    fn draw_tz(&mut self, c: &mut Canvas) -> f32 {
        let shown = ime::apply_preedit_visible(&self.filter, &self.preedit, false);
        let current = self.info.timezone.clone();
        let status = self.status.clone();
        let focus = self.filter_focus;
        let zones = self.zone_rows(&shown);
        let empty_list = self.tz_kind == TzKind::Empty;
        let mut y = 0.0;
        y = paint_status(c, y, &status);
        let y0 = y;
        y += c.search_field(y, &shown, focus);
        self.hits.push(Hit { y0, y1: y, kind: HitKind::Filter });
        if empty_list {
            y += c.empty(y, TZ_EMPTY_PHRASE);
        } else if zones.is_empty() {
            y += c.paragraph(y, "Ничего не найдено");
        }
        for (tz, place) in &zones {
            let mark = (tz == &current).then_some("\u{2713}");
            // Имя в заголовке: ряд обрежет «…». Нажатие отдаёт Area/City, не эту строку.
            // Русское название — заголовок, Area/City — подпись (как в KDE).
            let (title, sub) = if place.is_empty() {
                (tz.as_str(), None)
            } else {
                (place.as_str(), Some(tz.as_str()))
            };
            let row = Row {
                icon_bg: theme::BLUE,
                glyph: '\0',
                title,
                subtitle: sub,
                trailing: mark,
                chevron: false,
            };
            y = self.hit_row(c, y, &row, HitKind::Zone(tz.clone()));
        }
        y + 24.0
    }

    fn draw_lang(&mut self, c: &mut Canvas) -> f32 {
        let cur = self.locale.lang.clone();
        let status = self.status.clone();
        let mut y = 0.0;
        y = paint_status(c, y, &status);
        y = self.choice_row(c, y, "Русский", cur == "ru_RU.UTF-8", HitKind::LangRu);
        y = self.choice_row(c, y, "Английский", cur == "en_US.UTF-8", HitKind::LangEn);
        y + 24.0
    }

    fn draw_keys(&mut self, c: &mut Canvas) -> f32 {
        let keys = self.frame_keyboard();
        let status = self.status.clone();
        let mut y = 0.0;
        y = paint_status(c, y, &status);
        if keys.layouts.is_empty() {
            y += c.empty(y, KEYS_EMPTY_PHRASE);
            return y + 24.0;
        }
        y = self.layout_row(c, y, datetime_info::layout_label("ru"), "ru", &keys, HitKind::LayoutRu);
        y = self.layout_row(c, y, datetime_info::layout_label("us"), "us", &keys, HitKind::LayoutUs);
        y + 24.0
    }

    fn choice_row(&mut self, c: &mut Canvas, y: f32, title: &str, on: bool, kind: HitKind) -> f32 {
        let mark = on.then_some("\u{2713}");
        self.hit_row(
            c,
            y,
            &Row {
                icon_bg: theme::PURPLE,
                glyph: '\0',
                title,
                subtitle: None,
                trailing: mark,
                chevron: false,
            },
            kind,
        )
    }

    fn layout_row(&mut self, c: &mut Canvas, y: f32, title: &str, code: &str, keys: &KeyboardConfig, kind: HitKind) -> f32 {
        let on = keys.layouts.iter().any(|item| item == code);
        let current = on && keys.current == code;
        let sub = if current {
            "Текущая"
        } else if on {
            "Включена"
        } else {
            "Выключена"
        };
        let mark = current.then_some("\u{2713}");
        self.hit_row(
            c,
            y,
            &Row {
                icon_bg: theme::ORANGE,
                glyph: '\0',
                title,
                subtitle: Some(sub),
                trailing: mark,
                chevron: false,
            },
            kind,
        )
    }

    fn hit_row(&mut self, c: &mut Canvas, y: f32, row: &Row<'_>, kind: HitKind) -> f32 {
        let y0 = y;
        let h = c.row(y, row);
        self.hits.push(Hit { y0, y1: y0 + h, kind });
        y0 + h
    }

    fn hit_toggle(&mut self, c: &mut Canvas, y: f32, row: &Row<'_>, on: bool, kind: HitKind) -> f32 {
        let y0 = y;
        let h = c.toggle(y, row, on);
        self.hits.push(Hit { y0, y1: y0 + h, kind });
        y0 + h
    }

    fn open_view(&mut self, view: View) {
        self.view = view;
        self.tz_kind = TzKind::Normal;
        self.keys_blank = false;
        self.status.clear();
        self.reset_query();
        self.hits.clear();
    }

    fn reset_query(&mut self) {
        self.filter_focus = false;
        self.preedit.clear();
        self.filter.clear();
    }

    fn toggle_ntp(&mut self) {
        let on = !self.info.ntp;
        match datetime_info::set_ntp(on) {
            Ok(()) => {
                if crate::nav::mutations_allowed() {
                    let fresh = datetime_info::read_datetime();
                    if fresh.timezone != "—" {
                        self.info = fresh;
                    }
                }
                self.info.ntp = on;
                self.status.clear();
            }
            Err(e) => self.status = e,
        }
    }

    fn apply_tz(&mut self, tz: &str) {
        self.filter_focus = false;
        self.preedit.clear();
        if self.tz_kind != TzKind::Normal {
            // Демо-кадр: шину не зовём. В систему ушёл бы Area/City из модели, не русское имя.
            self.info.timezone = tz.to_string();
            self.status.clear();
            self.view = View::Main;
            self.tz_kind = TzKind::Normal;
            self.reset_query();
            self.hits.clear();
            return;
        }
        match datetime_info::set_timezone(tz) {
            Ok(()) => {
                if crate::nav::mutations_allowed() {
                    let fresh = datetime_info::read_datetime();
                    if fresh.timezone != "—" {
                        self.info = fresh;
                    }
                }
                self.info.timezone = tz.to_string();
                self.status.clear();
                self.view = View::Main;
                self.reset_query();
                self.hits.clear();
            }
            Err(e) => self.status = e,
        }
    }

    fn apply_lang(&mut self, lang: &str) {
        let cfg = LocaleConfig { lang: lang.to_string() };
        if crate::nav::mutations_allowed() {
            if let Err(e) = datetime_info::save_locale(&cfg) {
                self.status = e;
                return;
            }
        }
        self.locale = cfg;
        self.status.clear();
    }

    fn apply_layout(&mut self, code: &str) {
        // Пустой вид только для дампа: save и шину не зовём. normalize по-прежнему не отдаёт пустой список.
        if self.keys_blank {
            return;
        }
        let mut layouts = self.keys.layouts.clone();
        let enabled = layouts.iter().any(|item| item == code);
        let cfg = if !enabled {
            layouts.push(code.to_string());
            datetime_info::normalize_keyboard(&layouts, &self.keys.current)
        } else if self.keys.current != code {
            datetime_info::normalize_keyboard(&layouts, code)
        } else if layouts.len() <= 1 {
            self.status = "Нужна хотя бы одна раскладка".into();
            return;
        } else {
            layouts.retain(|item| item != code);
            let next = layouts.first().cloned().unwrap_or_else(|| "ru".into());
            datetime_info::normalize_keyboard(&layouts, &next)
        };
        if crate::nav::mutations_allowed() {
            if let Err(e) = datetime_info::save_keyboard(&cfg) {
                self.status = e;
                return;
            }
            // Нет имени или ошибка Reload — не ошибка страницы, файл не откатываем.
            let _ = datetime_info::try_reload_keyboard();
        }
        self.keys = cfg;
        self.status.clear();
    }

    /// Модель списка поясов кадра. Пустой вид — пустой вектор, без «отключено» и «недоступно».
    fn zone_rows(&self, query: &str) -> Vec<(String, String)> {
        if self.tz_kind == TzKind::Empty {
            return Vec::new();
        }
        let mut rows = Vec::new();
        for tz in datetime_info::timezone_choices(&self.info.timezone) {
            let place = self.place_of(&tz);
            if zone_visible(&tz, &place, query) {
                rows.push((tz, place));
            }
        }
        rows
    }

    fn place_of(&self, tz: &str) -> String {
        if self.tz_kind == TzKind::Long && tz == LONG_ZONE_ID {
            LONG_ZONE_PLACE.to_string()
        } else {
            zone_place(tz).unwrap_or("").to_string()
        }
    }

    /// Раскладки, которые рисует кадр. `keyboard-empty` — ни одной, файл при этом не пишется.
    fn frame_keyboard(&self) -> KeyboardConfig {
        if self.keys_blank {
            KeyboardConfig { layouts: Vec::new(), current: String::new() }
        } else {
            self.keys.clone()
        }
    }
}

fn paint_status(c: &mut Canvas, y: f32, status: &str) -> f32 {
    if status.is_empty() {
        y
    } else {
        y + c.paragraph(y, status)
    }
}

fn zone_place(tz: &str) -> Option<&'static str> {
    match tz {
        "Europe/Kaliningrad" => Some("Калининград"),
        "Europe/Moscow" => Some("Москва"),
        "Europe/Samara" => Some("Самара"),
        "Asia/Yekaterinburg" => Some("Екатеринбург"),
        "Asia/Omsk" => Some("Омск"),
        "Asia/Krasnoyarsk" => Some("Красноярск"),
        "Asia/Irkutsk" => Some("Иркутск"),
        "Asia/Yakutsk" => Some("Якутск"),
        "Asia/Vladivostok" => Some("Владивосток"),
        "Asia/Magadan" => Some("Магадан"),
        "Asia/Kamchatka" => Some("Камчатка"),
        "UTC" => Some("Всемирное время"),
        _ => None,
    }
}

fn zone_visible(tz: &str, place: &str, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    tz.to_lowercase().contains(&query) || place.to_lowercase().contains(&query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subpages_back_and_keyboard() {
        let mut page = TimePage::demo();
        assert!(!page.keyboard_secret());
        assert!(!page.wants_keyboard());
        assert!(!page.on_back());
        assert_eq!(page.summary(), "Екатеринбург");
        assert_eq!(page.title(), "Дата и время");
        assert!(page.info.ntp);
        assert_eq!(page.info.time, "вс, 25 октября 2026, 12:00");

        page.show("timezone");
        assert_eq!(page.title(), "Часовой пояс");
        assert!(!page.wants_keyboard());
        page.filter_focus = true;
        assert!(page.wants_keyboard());

        page.show("language");
        assert!(!page.wants_keyboard());
        assert_eq!(page.title(), "Язык");
        assert!(page.on_back());
        assert_eq!(page.title(), "Дата и время");
        assert!(!page.on_back());

        page.show("keyboard");
        assert_eq!(page.title(), "Клавиатура");
        assert!(page.on_back());
        page.show("nope");
        assert_eq!(page.title(), "Дата и время");
        page.show("main");
        assert_eq!(page.title(), "Дата и время");
    }

    #[test]
    fn dump_views_long_zone_empty_lists_no_write() {
        let mut page = TimePage::demo();
        page.show("timezone-long");
        assert_eq!(page.title(), "Часовой пояс");
        let rows = page.zone_rows("");
        let long = rows.iter().find(|(_, place)| place.chars().count() >= 70).expect("длинное имя пояса");
        assert!(datetime_info::validate_timezone(&long.0).is_ok(), "{}", long.0);
        assert!(long.0.contains('/'), "{}", long.0);
        assert_ne!(long.0, long.1);
        assert!(!TZ_EMPTY_PHRASE.contains("отключено"));
        assert!(!TZ_EMPTY_PHRASE.contains("недоступно"));
        assert!(!KEYS_EMPTY_PHRASE.contains("отключено"));

        page.show("timezone-empty");
        assert!(page.zone_rows("").is_empty());
        assert_eq!(page.title(), "Часовой пояс");

        page.show("timezone");
        let normal = page.zone_rows("");
        assert!(!normal.is_empty());
        assert!(normal.iter().all(|(_, place)| place.chars().count() < 70));

        let dir = std::env::temp_dir().join(format!(
            "n9-settings-kb-empty-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _dir = TmpDir(dir.clone());
        let kb = dir.join("keyboard.toml");
        let _env = EnvRestore::set("N9_KEYBOARD_CONFIG", kb.as_os_str());
        page.show("keyboard-empty");
        assert_eq!(page.title(), "Клавиатура");
        assert!(page.frame_keyboard().layouts.is_empty());
        assert_eq!(KEYS_EMPTY_PHRASE, "Раскладка не выбрана");
        page.apply_layout("ru");
        page.apply_layout("us");
        let _ = page.on_tap(8.0, 8.0);
        assert!(!kb.exists());
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        assert_eq!(datetime_info::normalize_keyboard(&[], "us").layouts, vec!["ru".to_string()]);
        page.show("keyboard");
        assert!(!page.frame_keyboard().layouts.is_empty());
        assert_eq!(page.title(), "Клавиатура");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    struct TmpDir(std::path::PathBuf);
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct EnvRestore {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl EnvRestore {
        fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
            let prev = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, prev }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}
