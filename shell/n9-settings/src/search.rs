//! Статический каталог настроек. Пустой запрос не раскрывает весь список:
//! на домашнем экране в этом случае остаются категории.

use crate::nav::Screen;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub title: &'static str,
    pub subtitle: &'static str,
    pub screen: Screen,
    pub view: &'static str,
}

const CATALOG: &[Hit] = &[
    Hit { title: "Wi‑Fi", subtitle: "Беспроводные сети", screen: Screen::Network, view: "wifi" },
    Hit { title: "Точка доступа", subtitle: "Раздача интернета", screen: Screen::Network, view: "hotspot" },
    Hit { title: "Мобильная сеть", subtitle: "SIM и передача данных", screen: Screen::Network, view: "mobile" },
    Hit { title: "APN", subtitle: "Точки доступа", screen: Screen::Network, view: "apn" },
    Hit { title: "Bluetooth", subtitle: "Устройства рядом", screen: Screen::Bluetooth, view: "list" },
    Hit { title: "Звук", subtitle: "Громкость", screen: Screen::Sound, view: "main" },
    Hit { title: "Мелодия", subtitle: "Звонок", screen: Screen::Sound, view: "ringtone" },
    Hit { title: "Устройство вывода", subtitle: "Динамик и наушники", screen: Screen::Sound, view: "output" },
    Hit { title: "Вибрация", subtitle: "Отклик", screen: Screen::Sound, view: "main" },
    Hit { title: "Уведомления", subtitle: "Показ", screen: Screen::Notifications, view: "main" },
    Hit { title: "Не беспокоить", subtitle: "Уведомления", screen: Screen::Notifications, view: "main" },
    Hit { title: "Экран", subtitle: "Яркость и оформление", screen: Screen::Display, view: "main" },
    Hit { title: "Яркость", subtitle: "Экран", screen: Screen::Display, view: "main" },
    Hit { title: "Ночной цвет", subtitle: "Экран", screen: Screen::Display, view: "night" },
    Hit { title: "Тёмная тема", subtitle: "Экран", screen: Screen::Display, view: "main" },
    Hit { title: "Размер шрифта", subtitle: "Экран", screen: Screen::Display, view: "main" },
    Hit { title: "Автояркость", subtitle: "Экран", screen: Screen::Display, view: "main" },
    Hit { title: "Режим рабочего стола", subtitle: "Экран", screen: Screen::Display, view: "main" },
    Hit { title: "Батарея", subtitle: "Заряд", screen: Screen::Battery, view: "main" },
    Hit { title: "Экономия", subtitle: "Батарея", screen: Screen::Battery, view: "main" },
    Hit { title: "Дата и время", subtitle: "Часы", screen: Screen::DateTime, view: "main" },
    Hit { title: "Часовой пояс", subtitle: "Дата и время", screen: Screen::DateTime, view: "timezone" },
    Hit { title: "Язык", subtitle: "Дата и время", screen: Screen::DateTime, view: "language" },
    Hit { title: "Клавиатура", subtitle: "Ввод", screen: Screen::DateTime, view: "keyboard" },
    Hit { title: "Приложения", subtitle: "Установленные", screen: Screen::Apps, view: "list" },
    Hit { title: "Приложения по умолчанию", subtitle: "Приложения", screen: Screen::Apps, view: "defaults" },
    Hit { title: "Обои", subtitle: "Фон рабочего стола", screen: Screen::Wallpaper, view: "main" },
    Hit { title: "Хранилище", subtitle: "Память устройства", screen: Screen::Storage, view: "" },
    Hit { title: "О телефоне", subtitle: "Устройство", screen: Screen::About, view: "" },
    Hit { title: "Информация", subtitle: "О телефоне", screen: Screen::About, view: "" },
];

/// Подстрока без регистра в title + subtitle. Пустой (и пробельный) запрос — пустой vec.
pub fn filter(q: &str) -> Vec<Hit> {
    let q = q.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let needle = q.to_lowercase();
    CATALOG
        .iter()
        .copied()
        .filter(|h| {
            let mut hay = String::with_capacity(h.title.len() + h.subtitle.len() + 1);
            hay.push_str(h.title);
            hay.push(' ');
            hay.push_str(h.subtitle);
            hay.to_lowercase().contains(&needle)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_query_case_and_empty() {
        let hits = filter("экр");
        assert!(hits.iter().any(|h| h.title == "Экран" && h.screen == Screen::Display && h.view == "main"));
        assert!(filter("уведомления").iter().any(|h| h.title == "Уведомления" && h.screen == Screen::Notifications && h.view == "main"));
        assert!(filter("не беспокоить").iter().any(|h| h.title == "Не беспокоить" && h.screen == Screen::Notifications && h.view == "main"));
        assert!(filter("информация").iter().any(|h| h.title == "Информация" && h.screen == Screen::About && h.view == ""));
        assert!(filter("рабочего стола").iter().any(|h| {
            h.title == "Режим рабочего стола" && h.screen == Screen::Display && h.view == "main"
        }));
        assert!(filter("тёмная тема").iter().any(|h| h.title == "Тёмная тема" && h.screen == Screen::Display && h.view == "main"));
        assert!(filter("размер шрифта").iter().any(|h| h.title == "Размер шрифта" && h.screen == Screen::Display && h.view == "main"));
        assert!(filter("автояркость").iter().any(|h| h.title == "Автояркость" && h.screen == Screen::Display && h.view == "main"));
        assert!(filter("ЭКР").iter().any(|h| h.title == "Экран"));
        assert!(filter("Экран").iter().any(|h| h.title == "Экран"));
        let _ = filter("wifi");
        let _ = filter("вай");
        assert!(filter("").is_empty());
        assert!(filter("   ").is_empty());
        assert!(filter("нет-такого-пункта").is_empty());
    }
}
