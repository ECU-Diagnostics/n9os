//! Главный список: поле поиска, затем категории. Непустой запрос заменяет категории результатами.
use crate::ime;
use crate::nav::{Effect, Screen};
use crate::search::{self, Hit};
use crate::theme;
use crate::widgets::{Canvas, Row, FIELD_H, ROW_SUB};

pub struct HomePage {
    pub network: String,
    pub bluetooth: String,
    pub display: String,
    pub sound: String,
    pub notifications: String,
    pub battery: String,
    pub storage: String,
    pub apps: String,
    pub time: String,
    pub about: String,
    pub wallpaper: String,
    query: String,
    preedit: String,
    search_focus: bool,
}

enum Entry {
    Push(Screen),
    Mobile,
}

struct Item {
    title: &'static str,
    sub_idx: Option<usize>,
    bg: [u8; 3],
    glyph: char,
    entry: Entry,
}

const ITEMS: [Item; 12] = [
    Item { title: "Сеть и интернет", sub_idx: Some(0), bg: theme::BLUE2, glyph: theme::WIFI, entry: Entry::Push(Screen::Network) },
    Item { title: "Мобильная сеть", sub_idx: None, bg: theme::TEAL, glyph: theme::CELL, entry: Entry::Mobile },
    Item { title: "Bluetooth", sub_idx: Some(1), bg: theme::BLUE, glyph: theme::BT, entry: Entry::Push(Screen::Bluetooth) },
    Item { title: "Экран", sub_idx: Some(2), bg: theme::GREEN, glyph: theme::BRIGHT, entry: Entry::Push(Screen::Display) },
    Item { title: "Звук", sub_idx: Some(3), bg: theme::PURPLE, glyph: theme::VOLUME, entry: Entry::Push(Screen::Sound) },
    Item { title: "Уведомления", sub_idx: Some(4), bg: theme::ORANGE, glyph: theme::INFO, entry: Entry::Push(Screen::Notifications) },
    Item { title: "Батарея", sub_idx: Some(5), bg: theme::GREEN, glyph: theme::BATTERY, entry: Entry::Push(Screen::Battery) },
    Item { title: "Хранилище", sub_idx: Some(6), bg: theme::ORANGE, glyph: theme::STORAGE, entry: Entry::Push(Screen::Storage) },
    Item { title: "Приложения", sub_idx: Some(7), bg: theme::BLUE, glyph: theme::APPS, entry: Entry::Push(Screen::Apps) },
    Item { title: "Дата и время", sub_idx: Some(8), bg: theme::TEAL, glyph: theme::SCHEDULE, entry: Entry::Push(Screen::DateTime) },
    Item { title: "Обои", sub_idx: Some(10), bg: theme::PURPLE, glyph: theme::IMAGE, entry: Entry::Push(Screen::Wallpaper) },
    Item { title: "О телефоне", sub_idx: Some(9), bg: theme::GREY, glyph: theme::PHONE, entry: Entry::Push(Screen::About) },
];

impl HomePage {
    pub fn demo() -> Self {
        Self {
            network: "n9-home".into(),
            bluetooth: "Включено".into(),
            display: "Светлая, 30 секунд".into(),
            sound: "40%".into(),
            notifications: "Включены".into(),
            battery: "76%".into(),
            storage: "22,0 ГБ из 64,0 ГБ".into(),
            apps: "Установленные".into(),
            time: "Екатеринбург".into(),
            about: "Meizu Note 9".into(),
            wallpaper: "Next".into(),
            query: String::new(),
            preedit: String::new(),
            search_focus: false,
        }
    }

    pub fn set_query(&mut self, q: &str) {
        self.query = q.to_string();
        self.preedit.clear();
        self.search_focus = false;
    }

    pub fn clear_query(&mut self) {
        self.query.clear();
        self.preedit.clear();
        self.search_focus = false;
    }

    fn visible(&self) -> String {
        ime::apply_preedit_visible(&self.query, &self.preedit, false)
    }

    fn subtitle(&self, idx: Option<usize>) -> &str {
        match idx {
            Some(0) => &self.network,
            Some(1) => &self.bluetooth,
            Some(2) => &self.display,
            Some(3) => &self.sound,
            Some(4) => &self.notifications,
            Some(5) => &self.battery,
            Some(6) => &self.storage,
            Some(7) => &self.apps,
            Some(8) => &self.time,
            Some(9) => &self.about,
            Some(10) => &self.wallpaper,
            _ => "SIM и передача данных",
        }
    }

    pub fn wants_keyboard(&self) -> bool {
        self.search_focus
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, text: &str) {
        if !self.search_focus {
            return;
        }
        ime::apply_commit(&mut self.query, text);
        self.preedit.clear();
    }

    pub fn preedit_text(&mut self, text: &str) {
        if self.search_focus {
            self.preedit = text.to_string();
        }
    }

    pub fn delete_surrounding(&mut self, before: usize, after: usize) {
        if self.search_focus {
            ime::apply_delete(&mut self.query, before, after);
        }
    }

    pub fn draw(&self, c: &mut Canvas) -> f32 {
        let shown = self.visible();
        let mut y = c.search_field(0.0, &shown, self.search_focus);
        let q = shown.trim();
        if q.is_empty() {
            for item in &ITEMS {
                let sub = self.subtitle(item.sub_idx);
                let row = Row {
                    icon_bg: item.bg,
                    glyph: item.glyph,
                    title: item.title,
                    subtitle: Some(sub),
                    trailing: None,
                    chevron: true,
                };
                y += c.row(y, &row);
            }
            return y;
        }
        let hits = search::filter(q);
        if hits.is_empty() {
            y += c.empty(y, "Ничего не найдено");
            return y;
        }
        for hit in &hits {
            let (bg, glyph) = hit_icon(hit);
            let row = Row {
                icon_bg: bg,
                glyph,
                title: hit.title,
                subtitle: Some(hit.subtitle),
                trailing: None,
                chevron: true,
            };
            y += c.row(y, &row);
        }
        y
    }

    /// Поле поиска — верхние FIELD_H. Пустой запрос: категории, «Мобильная сеть» — Open.
    /// Непустой: filter, тап — Open. Фокус только по тапу в поле.
    pub fn on_tap(&mut self, x: f32, content_y: f32) -> Effect {
        if !x.is_finite() || !content_y.is_finite() || content_y < 0.0 {
            return Effect::None;
        }
        if content_y < FIELD_H {
            self.search_focus = true;
            return Effect::Dirty;
        }
        let q = self.visible();
        self.search_focus = false;
        self.preedit.clear();
        let y = content_y - FIELD_H;
        if q.trim().is_empty() {
            if y < 0.0 {
                return Effect::None;
            }
            let idx = (y / ROW_SUB) as usize;
            return match ITEMS.get(idx).map(|it| &it.entry) {
                Some(Entry::Push(screen)) => Effect::Push(*screen),
                Some(Entry::Mobile) => Effect::Open(Screen::Network, "mobile".into()),
                None => Effect::None,
            };
        }
        let hits = search::filter(q.trim());
        if hits.is_empty() || y < 0.0 {
            return Effect::None;
        }
        let idx = (y / ROW_SUB) as usize;
        match hits.get(idx) {
            Some(h) => Effect::Open(h.screen, h.view.to_string()),
            None => Effect::None,
        }
    }
}

fn hit_icon(hit: &Hit) -> ([u8; 3], char) {
    match (hit.screen, hit.view) {
        (Screen::Network, "mobile") => (theme::TEAL, theme::CELL),
        (Screen::Network, "apn") => (theme::TEAL, theme::SIM),
        (Screen::Network, "hotspot") => (theme::BLUE2, theme::WIFI),
        (Screen::Network, _) => (theme::BLUE2, theme::WIFI),
        (Screen::Bluetooth, _) => (theme::BLUE, theme::BT),
        (Screen::Sound, "ringtone") => (theme::PURPLE, theme::RING),
        (Screen::Sound, "output") => (theme::PURPLE, theme::MUSIC),
        (Screen::Sound, _) => (theme::PURPLE, theme::VOLUME),
        (Screen::Display, "night") => (theme::PURPLE, theme::DARK),
        (Screen::Display, _) => (theme::GREEN, theme::BRIGHT),
        (Screen::Battery, _) => (theme::GREEN, theme::BATTERY),
        (Screen::Storage, _) => (theme::ORANGE, theme::STORAGE),
        (Screen::Apps, _) => (theme::BLUE, theme::APPS),
        (Screen::DateTime, _) => (theme::TEAL, theme::SCHEDULE),
        (Screen::About, _) => (theme::GREY, theme::PHONE),
        (Screen::Notifications, _) => (theme::ORANGE, theme::INFO),
        (Screen::Wallpaper, _) => (theme::PURPLE, theme::IMAGE),
        (Screen::Home, _) => (theme::GREY, theme::SEARCH),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_field_categories_and_search() {
        let mut h = HomePage::demo();
        assert_eq!(h.network, "n9-home");
        assert_eq!(h.display, "Светлая, 30 секунд");
        assert_eq!(h.notifications, "Включены");
        assert_eq!(h.battery, "76%");
        assert_eq!(h.storage, "22,0 ГБ из 64,0 ГБ");
        assert!(!h.wants_keyboard());
        assert!(!h.keyboard_secret());

        assert_eq!(h.on_tap(10.0, 0.0), Effect::Dirty);
        assert!(h.wants_keyboard());
        assert!(!h.keyboard_secret());
        h.commit_text("экран");
        assert_eq!(h.on_tap(20.0, FIELD_H + 0.5), Effect::Open(Screen::Display, "main".into()));
        assert!(!h.wants_keyboard());

        let mut h = HomePage::demo();
        h.preedit_text("экран");
        assert_eq!(h.on_tap(10.0, FIELD_H), Effect::Push(Screen::Network));

        assert_eq!(h.on_tap(10.0, FIELD_H), Effect::Push(Screen::Network));
        assert_eq!(h.on_tap(300.0, FIELD_H + ROW_SUB * 0.5), Effect::Push(Screen::Network));
        assert_eq!(h.on_tap(8.0, FIELD_H + ROW_SUB), Effect::Open(Screen::Network, "mobile".into()));
        assert_eq!(h.on_tap(8.0, FIELD_H + 5.0 * ROW_SUB), Effect::Push(Screen::Notifications));
        assert_eq!(h.on_tap(8.0, FIELD_H + 6.0 * ROW_SUB - 0.5), Effect::Push(Screen::Notifications));
        assert_eq!(h.on_tap(8.0, FIELD_H + 6.0 * ROW_SUB), Effect::Push(Screen::Battery));
        assert_eq!(h.on_tap(8.0, FIELD_H + 7.0 * ROW_SUB - 0.5), Effect::Push(Screen::Battery));
        assert_eq!(h.on_tap(8.0, -1.0), Effect::None);
        assert_eq!(h.on_tap(8.0, FIELD_H + ITEMS.len() as f32 * ROW_SUB), Effect::None);
        assert_eq!(h.on_tap(f32::NAN, 10.0), Effect::None);

        let mut h = HomePage::demo();
        assert_eq!(h.on_tap(4.0, 4.0), Effect::Dirty);
        h.commit_text("хранил");
        h.delete_surrounding(6, 0);
        assert_eq!(h.on_tap(4.0, FIELD_H + 0.5), Effect::Push(Screen::Network));
    }
}
