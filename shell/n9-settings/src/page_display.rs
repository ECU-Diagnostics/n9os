//! Раздел «Экран»: яркость, автоблокировка, тема, шрифт, ночной цвет.
//! Тема, ночь и масштаб пишутся в power.toml и в файлы предпочтений оболочки.
use crate::nav::Effect;
use crate::powercfg::{self, PowerConfig, FONT_CHOICES, FONT_LABELS, NIGHT_TEMPS, TIMEOUT_CHOICES};
use crate::theme;
use crate::widgets::{slider_value_from_x, Canvas, Row};

const GLYPH_AUTO: char = '\u{e1ab}';
const GLYPH_NIGHT: char = '\u{f03d}';
const GLYPH_FONT: char = '\u{e245}';

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    Night,
}

#[derive(Clone, Copy)]
enum ZoneKind {
    Bright,
    Auto,
    Timeout(u32),
    Dark,
    Font(u8),
    OpenNight,
    NightToggle,
    Temp(u32),
    Home(u8),
}

struct Zone {
    y0: f32,
    y1: f32,
    kind: ZoneKind,
}

pub struct DisplayPage {
    cfg: PowerConfig,
    drag: bool,
    vw: f32,
    live: bool,
    view: View,
    sensor_present: bool,
    sensor_probed: bool,
    status: String,
    zones: Vec<Zone>,
    /// android | grid | live. Пишется в shell.toml, рисует n9-shell.
    home_mode: String,
}

impl DisplayPage {
    pub fn demo() -> Self {
        Self {
            cfg: PowerConfig {
                theme: "light".into(),
                brightness: 0.62,
                screen_timeout_secs: 30,
                auto_brightness: true,
                night_color: false,
                night_temp: 3500,
                font_scale: 1.0,
            },
            drag: false,
            vw: 393.0,
            live: false,
            view: View::Main,
            sensor_present: true,
            sensor_probed: true,
            status: String::new(),
            zones: Vec::new(),
            home_mode: "android".into(),
        }
    }

    pub fn live() -> Self {
        let mut cfg = powercfg::load();
        if let Some(b) = powercfg::read_backlight() {
            cfg.brightness = b.clamp(0.0, 1.0);
        }
        let mut page = Self::demo();
        page.cfg = cfg;
        page.live = true;
        page.sensor_present = powercfg::probe_light_sensor();
        page.sensor_probed = true;
        page.home_mode = load_desktop_mode();
        page
    }

    /// Тёмная тема и масштаб шрифта. `"dark"` → true, иначе false.
    pub fn appearance(&self) -> (bool, f32) {
        (self.cfg.theme == "dark", self.cfg.font_scale)
    }

    /// Только `cfg.theme` и `cfg.font_scale`. Файлы не пишет.
    pub fn force_appearance(&mut self, dark: bool, font: f32) {
        self.cfg.theme = if dark { "dark" } else { "light" }.into();
        self.cfg.font_scale = font;
    }

    /// `"night"` — ночной цвет. `"dark"` — главный экран и theme=dark.
    /// `"font"` — главный экран, font_scale=1.30, theme=light.
    /// `"main"` и неизвестное — главный экран, внешний вид не сбрасывают.
    /// Файлы не пишет.
    pub fn show(&mut self, view: &str) {
        self.view = if view == "night" { View::Night } else { View::Main };
        self.drag = false;
        self.zones.clear();
        match view {
            "dark" => self.cfg.theme = "dark".into(),
            "font" => {
                self.cfg.font_scale = 1.30;
                self.cfg.theme = "light".into();
            }
            _ => {}
        }
    }

    pub fn title(&self) -> String {
        match self.view {
            View::Main => "Экран".into(),
            View::Night => "Ночной цвет".into(),
        }
    }

    pub fn on_back(&mut self) -> bool {
        if self.view == View::Night {
            self.view = View::Main;
            self.drag = false;
            self.zones.clear();
            true
        } else {
            false
        }
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        let (dark, scale) = self.appearance();
        theme::set_dark(dark);
        theme::set_font_scale(scale);
        self.vw = c.vw;
        match self.view {
            View::Main => self.draw_main(c),
            View::Night => self.draw_night(c),
        }
    }

    pub fn on_press(&mut self, x: f32, content_y: f32) -> bool {
        if self.view != View::Main {
            return false;
        }
        if matches!(self.hit(content_y), Some(ZoneKind::Bright)) {
            if self.sensor_present && self.cfg.auto_brightness {
                return false;
            }
            self.drag = true;
            self.cfg.brightness = slider_value_from_x(x, self.vw).clamp(0.0, 1.0);
            return true;
        }
        false
    }

    pub fn on_drag(&mut self, x: f32, _content_y: f32) {
        if self.drag && !(self.sensor_present && self.cfg.auto_brightness) {
            self.cfg.brightness = slider_value_from_x(x, self.vw).clamp(0.0, 1.0);
        }
    }

    pub fn on_release(&mut self) {
        if !self.drag {
            return;
        }
        self.drag = false;
        if self.sensor_present && self.cfg.auto_brightness {
            return;
        }
        if !crate::nav::mutations_allowed() {
            return;
        }
        let _ = powercfg::save(&self.cfg);
        let _ = powercfg::write_backlight(self.cfg.brightness);
        let _ = powercfg::push_brightness(self.cfg.brightness);
    }

    pub fn on_tap(&mut self, _x: f32, content_y: f32) -> Effect {
        match self.hit(content_y) {
            Some(ZoneKind::Timeout(secs)) => {
                self.cfg.screen_timeout_secs = secs;
                self.persist();
            }
            Some(ZoneKind::Auto) => {
                if self.sensor_present {
                    self.cfg.auto_brightness = !self.cfg.auto_brightness;
                    self.persist();
                }
            }
            Some(ZoneKind::Dark) => {
                self.cfg.theme = if self.cfg.theme == "dark" { "light" } else { "dark" }.into();
                self.persist();
            }
            Some(ZoneKind::Font(i)) => {
                if let Some(&scale) = FONT_CHOICES.get(i as usize) {
                    self.cfg.font_scale = scale;
                    self.persist();
                }
            }
            Some(ZoneKind::OpenNight) => self.show("night"),
            Some(ZoneKind::NightToggle) => {
                self.cfg.night_color = !self.cfg.night_color;
                self.persist_night();
            }
            Some(ZoneKind::Temp(k)) => {
                self.cfg.night_temp = k;
                self.persist_night();
            }
            Some(ZoneKind::Home(i)) => {
                if let Some(&(id, _)) = HOME_MODES.get(i as usize) {
                    self.home_mode = id.to_string();
                    self.persist_home();
                }
            }
            Some(ZoneKind::Bright) | None => {}
        }
        Effect::None
    }

    pub fn wants_keyboard(&self) -> bool {
        false
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, _: &str) {}

    pub fn preedit_text(&mut self, _: &str) {}

    pub fn delete_surrounding(&mut self, _: usize, _: usize) {}

    pub fn summary(&self) -> String {
        let theme = if self.cfg.theme == "dark" { "Тёмная" } else { "Светлая" };
        format!("{theme}, {}", powercfg::timeout_label(self.cfg.screen_timeout_secs))
    }

    pub fn refresh(&mut self) {
        if !self.live || self.drag {
            return;
        }
        if !self.sensor_probed {
            self.sensor_present = powercfg::probe_light_sensor();
            self.sensor_probed = true;
        }
        if self.cfg.auto_brightness {
            if let Some(lux) = powercfg::read_lux() {
                self.cfg.brightness = powercfg::lux_to_brightness(lux);
                if crate::nav::mutations_allowed() {
                    let _ = powercfg::save(&self.cfg);
                    let _ = powercfg::write_backlight(self.cfg.brightness);
                    let _ = powercfg::push_brightness(self.cfg.brightness);
                }
                return;
            }
        }
        if let Some(b) = powercfg::read_backlight() {
            self.cfg.brightness = b.clamp(0.0, 1.0);
        }
    }

    fn persist_home(&mut self) {
        if !crate::nav::mutations_allowed() {
            return;
        }
        if let Err(e) = save_desktop_mode(&self.home_mode) {
            self.status = e;
        }
    }

    fn persist(&mut self) {
        if !crate::nav::mutations_allowed() {
            return;
        }
        let _ = powercfg::save(&self.cfg);
    }

    fn persist_night(&mut self) {
        if !crate::nav::mutations_allowed() {
            return;
        }
        let _ = powercfg::save(&self.cfg);
        self.status = match powercfg::push_night_color(self.cfg.night_color, self.cfg.night_temp) {
            Ok(()) => String::new(),
            Err(_) => "Сохранено, служба не ответила".into(),
        };
    }

    fn draw_main(&mut self, c: &mut Canvas) -> f32 {
        let bright = self.cfg.brightness.clamp(0.0, 1.0);
        let timeout = self.cfg.screen_timeout_secs;
        let dark = self.cfg.theme == "dark";
        let auto_on = self.sensor_present && self.cfg.auto_brightness;
        let auto_sub = if !self.sensor_present {
            "Датчика нет"
        } else if self.cfg.auto_brightness {
            "Включена"
        } else {
            "Выключена"
        };
        let dark_sub = if dark { "Тёмная" } else { "Светлая" };
        let night_sub = if self.cfg.night_color { "Вкл" } else { "Выкл" };
        let font = self.cfg.font_scale;
        let mut zones = Vec::new();
        let mut y = 0.0;
        let bright_row = Row {
            icon_bg: theme::GREEN,
            glyph: theme::BRIGHT,
            title: "Яркость",
            subtitle: None,
            trailing: None,
            chevron: false,
        };
        let y0 = y;
        y += c.slider(y, &bright_row, bright);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::Bright });
        let auto = Row {
            icon_bg: theme::GREEN,
            glyph: GLYPH_AUTO,
            title: "Автояркость",
            subtitle: Some(auto_sub),
            trailing: None,
            chevron: false,
        };
        let y0 = y;
        y += c.toggle(y, &auto, auto_on);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::Auto });
        y += c.section(y, "Автоблокировка");
        for &secs in &TIMEOUT_CHOICES {
            let mark = if timeout == secs { Some("✓") } else { None };
            let row = Row {
                icon_bg: theme::GREY,
                glyph: '\0',
                title: powercfg::timeout_label(secs),
                subtitle: None,
                trailing: mark,
                chevron: false,
            };
            let y0 = y;
            y += c.row(y, &row);
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Timeout(secs) });
        }
        let dark_row = Row {
            icon_bg: theme::PURPLE,
            glyph: theme::DARK,
            title: "Тёмная тема",
            subtitle: Some(dark_sub),
            trailing: None,
            chevron: false,
        };
        let y0 = y;
        y += c.toggle(y, &dark_row, dark);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::Dark });
        y += c.section(y, "Режим рабочего стола");
        let mode = self.home_mode.clone();
        for (i, &(id, label)) in HOME_MODES.iter().enumerate() {
            let mark = if mode == id { Some("✓") } else { None };
            let row = Row {
                icon_bg: theme::BLUE,
                glyph: '\0',
                title: label,
                subtitle: Some(HOME_SUBS[i]),
                trailing: mark,
                chevron: false,
            };
            let y0 = y;
            y += c.row(y, &row);
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Home(i as u8) });
        }
        y += c.section(y, "Размер шрифта");
        for (i, (&scale, label)) in FONT_CHOICES.iter().zip(FONT_LABELS).enumerate() {
            let mark = if (font - scale).abs() < 0.02 { Some("✓") } else { None };
            let row = Row {
                icon_bg: theme::TEAL,
                glyph: GLYPH_FONT,
                title: label,
                subtitle: None,
                trailing: mark,
                chevron: false,
            };
            let y0 = y;
            y += c.row(y, &row);
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Font(i as u8) });
        }
        let night = Row {
            icon_bg: theme::ORANGE,
            glyph: GLYPH_NIGHT,
            title: "Ночной цвет",
            subtitle: Some(night_sub),
            trailing: None,
            chevron: true,
        };
        let y0 = y;
        y += c.row(y, &night);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::OpenNight });
        self.zones = zones;
        y
    }

    fn draw_night(&mut self, c: &mut Canvas) -> f32 {
        let on = self.cfg.night_color;
        let temp = self.cfg.night_temp;
        let sub = if on { "Вкл" } else { "Выкл" };
        let status = self.status.clone();
        let mut labels = Vec::with_capacity(NIGHT_TEMPS.len());
        for k in NIGHT_TEMPS {
            labels.push(format!("{k} K"));
        }
        let mut zones = Vec::new();
        let mut y = 0.0;
        let toggle = Row {
            icon_bg: theme::ORANGE,
            glyph: GLYPH_NIGHT,
            title: "Ночной цвет",
            subtitle: Some(sub),
            trailing: None,
            chevron: false,
        };
        let y0 = y;
        y += c.toggle(y, &toggle, on);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::NightToggle });
        y += c.section(y, "Температура");
        for (k, label) in NIGHT_TEMPS.iter().zip(labels.iter()) {
            let mark = if temp == *k { Some("✓") } else { None };
            let row = Row {
                icon_bg: theme::ORANGE,
                glyph: '\0',
                title: label.as_str(),
                subtitle: None,
                trailing: mark,
                chevron: false,
            };
            let y0 = y;
            y += c.row(y, &row);
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Temp(*k) });
        }
        if !status.is_empty() {
            y += c.paragraph(y, &status);
        }
        self.zones = zones;
        y
    }

    fn hit(&self, y: f32) -> Option<ZoneKind> {
        self.zones.iter().find(|z| y >= z.y0 && y < z.y1).map(|z| z.kind)
    }
}

/// Значения `desktop_mode` в ~/.config/n9/shell.toml. Читает n9-shell (L3).
const HOME_MODES: &[(&str, &str)] = &[
    ("android", "Android"),
    ("grid", "Рабочий стол"),
    ("live", "Живой стол"),
];
const HOME_SUBS: &[&str] = &[
    "Страницы приложений",
    "Значки, папки и файлы",
    "Папки, как в файловом менеджере",
];

fn shell_config_path() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("N9_SHELL_CONFIG") {
        return std::path::PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("N9_CONFIG") {
        return std::path::PathBuf::from(p);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::PathBuf::from(home).join(".config/n9/shell.toml")
}

fn parse_desktop_mode(text: &str) -> &'static str {
    let mut mode = "android";
    for line in text.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix("desktop_mode") else { continue };
        let rest = rest.trim_start();
        if !rest.starts_with('=') {
            continue;
        }
        if rest.contains("\"live\"") {
            mode = "live";
        } else if rest.contains("\"grid\"") {
            mode = "grid";
        } else if rest.contains("\"android\"") {
            mode = "android";
        }
    }
    mode
}

/// Убирает однострочный `desktop_mode = [...]` и дописывает его в конец.
/// Остальные строки (hidden, dock) не меняются: парсер n9-shell закрывает ключ по `]`.
fn upsert_desktop_mode(text: &str, mode: &str) -> String {
    let mode = match mode {
        "grid" | "live" => mode,
        _ => "android",
    };
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim();
        let ours = t.strip_prefix("desktop_mode").is_some_and(|rest| {
            let rest = rest.trim_start();
            rest.starts_with('=') && rest.contains(']')
        });
        if ours {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("desktop_mode = [\"{mode}\"]\n"));
    out
}

fn load_desktop_mode() -> String {
    let text = std::fs::read_to_string(shell_config_path()).unwrap_or_default();
    parse_desktop_mode(&text).to_string()
}

fn save_desktop_mode(mode: &str) -> Result<(), String> {
    let path = shell_config_path();
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|_| "Не удалось записать режим рабочего стола".to_string())?;
        }
    }
    let prev = std::fs::read_to_string(&path).unwrap_or_default();
    let next = upsert_desktop_mode(&prev, mode);
    std::fs::write(&path, next).map_err(|_| "Не удалось записать режим рабочего стола".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_summary_and_night_back() {
        let mut p = DisplayPage::demo();
        assert_eq!(p.summary(), "Светлая, 30 секунд");
        assert_eq!(p.cfg.theme, "light");
        assert!((p.cfg.brightness - 0.62).abs() < 0.001);
        assert_eq!(p.cfg.screen_timeout_secs, 30);
        assert!(p.cfg.auto_brightness);
        assert!(!p.cfg.night_color);
        assert!((p.cfg.font_scale - 1.0).abs() < 0.001);
        assert!(p.sensor_present);
        assert!(!p.keyboard_secret());
        assert!(!p.wants_keyboard());
        assert_eq!(p.title(), "Экран");
        assert!(!p.on_back());
        p.show("night");
        assert_eq!(p.title(), "Ночной цвет");
        assert!(p.on_back());
        assert_eq!(p.title(), "Экран");
        p.show("nope");
        assert_eq!(p.title(), "Экран");
        p.show("main");
        assert_eq!(p.title(), "Экран");
        p.cfg.theme = "dark".into();
        p.cfg.screen_timeout_secs = 0;
        assert_eq!(p.summary(), "Тёмная, Никогда");
    }

    #[test]
    fn missing_sensor_tap_does_not_enable_auto() {
        let mut p = DisplayPage::demo();
        p.sensor_present = false;
        p.cfg.auto_brightness = false;
        p.zones.push(Zone { y0: 0.0, y1: 80.0, kind: ZoneKind::Auto });
        let _ = p.on_tap(20.0, 10.0);
        assert!(!p.cfg.auto_brightness);
        p.cfg.auto_brightness = true;
        let _ = p.on_tap(20.0, 10.0);
        assert!(p.cfg.auto_brightness);
    }

    #[test]
    fn desktop_mode_keeps_shell_lists() {
        let src = "hidden = [\n  \"kate\",\n]\ndock = [\"firefox\"]\ndesktop_mode = [\"grid\"]\n";
        let out = upsert_desktop_mode(src, "live");
        assert!(out.contains("hidden = [\n  \"kate\",\n]"));
        assert!(out.contains("dock = [\"firefox\"]"));
        assert!(!out.contains("\"grid\""));
        assert!(out.trim_end().ends_with("desktop_mode = [\"live\"]"));
        assert_eq!(parse_desktop_mode(&out), "live");
        assert_eq!(parse_desktop_mode("desktop_mode = [\"nope\"]\n"), "android");
        assert_eq!(parse_desktop_mode(""), "android");
    }

    #[test]
    fn show_dark_and_font_keep_forced_theme() {
        let mut p = DisplayPage::demo();
        p.force_appearance(true, 1.15);
        assert!(p.appearance().0);
        assert!((p.appearance().1 - 1.15).abs() < 0.001);
        p.show("main");
        assert!(p.appearance().0);
        p.show("night");
        assert!(p.appearance().0);
        assert_eq!(p.title(), "Ночной цвет");
        p.show("nope");
        assert!(p.appearance().0);
        assert_eq!(p.title(), "Экран");
        p.show("dark");
        let (dark, _) = p.appearance();
        assert!(dark);
        assert_eq!(p.title(), "Экран");
        p.show("font");
        let (dark, scale) = p.appearance();
        assert!(!dark);
        assert!((scale - 1.30).abs() < 0.001);
        assert_eq!(p.cfg.theme, "light");
        assert_eq!(p.title(), "Экран");
        theme::set_dark(false);
        theme::set_font_scale(1.0);
    }

    #[test]
    fn auto_slider_does_not_rewrite_fraction() {
        let mut p = DisplayPage::demo();
        p.sensor_present = true;
        p.cfg.auto_brightness = true;
        p.cfg.brightness = 0.42;
        p.zones.push(Zone { y0: 0.0, y1: 80.0, kind: ZoneKind::Bright });
        assert!(!p.on_press(300.0, 10.0));
        assert!((p.cfg.brightness - 0.42).abs() < 0.001);
        p.on_drag(300.0, 10.0);
        assert!((p.cfg.brightness - 0.42).abs() < 0.001);
        p.cfg.auto_brightness = false;
        assert!((p.cfg.brightness - 0.42).abs() < 0.001);
        theme::set_dark(false);
        theme::set_font_scale(1.0);
    }

    #[test]
    fn demo_refresh_does_not_replace_brightness() {
        let mut p = DisplayPage::demo();
        assert!(!p.live);
        p.cfg.auto_brightness = true;
        p.cfg.brightness = 0.62;
        p.refresh();
        assert!((p.cfg.brightness - 0.62).abs() < 0.001);
        theme::set_dark(false);
        theme::set_font_scale(1.0);
    }
}
