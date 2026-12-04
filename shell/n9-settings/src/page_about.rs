//! Страница «О телефоне». Сброса нет. IMEI только маска. Серийный номер не читается.

use crate::about::{self, AboutInfo};
use crate::nav::Effect;
use crate::theme;
use crate::widgets::{Canvas, Row};

const LONG_MODEL: &str = "Смартфон Meizu Note 9 с очень длинным русским названием модели для проверки обрезки многоточием внутри ряда";
const LONG_CPU: &str = "Восьмиядерный процессор с очень длинным русским названием которое не помещается в строку ряда и обрезается";
const LONG_HOST: &str = "Длинное русское имя устройства которое не помещается в ряд настроек и должно обрезаться многоточием на экране";

enum AboutView {
    Normal,
    Long,
    Empty,
}

pub struct AboutPage {
    info: AboutInfo,
    live: bool,
    view: AboutView,
}

impl AboutPage {
    pub fn demo() -> Self {
        Self { info: about::demo_about(), live: false, view: AboutView::Normal }
    }

    pub fn live() -> Self {
        if demo_mode() {
            return Self::demo();
        }
        Self { info: about::read_about(), live: true, view: AboutView::Normal }
    }

    /// `"long"` — длинные модель, процессор и имя. `"empty"` — все поля «—».
    /// Пусто и неизвестное — обычный демо/live набор.
    pub fn show(&mut self, view: &str) {
        self.view = match view {
            "long" => AboutView::Long,
            "empty" => AboutView::Empty,
            _ => AboutView::Normal,
        };
    }

    pub fn title(&self) -> String {
        "О телефоне".to_string()
    }

    pub fn on_back(&mut self) -> bool {
        false
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        let info = self.shown();
        let imei = imei_for_row(&info.imei_masked);
        let empty = matches!(self.view, AboutView::Empty);
        let mut y = 0.0;
        y += c.section(y, "Информация");
        if empty {
            y += c.paragraph(y, "Сведений нет");
        }
        y += info_row(c, y, "Устройство", &info.model);
        y += info_row(c, y, "Процессор", &info.cpu);
        y += info_row(c, y, "Память", &info.ram);
        let (visible, matrix) = screen_values(&info.display);
        y += info_row(c, y, "Экран", &visible);
        if let Some(m) = &matrix {
            y += info_row(c, y, "Матрица", m);
        }
        y += info_row(c, y, "Графика", &info.gpu);
        y += info_row(c, y, "Ядро", &info.kernel);
        y += info_row(c, y, "Система", &info.pretty);
        y += info_row(c, y, "Версия", &info.version);
        y += info_row(c, y, "Имя устройства", &info.hostname);
        y += info_row(c, y, "IMEI", &imei);
        if imei != "—" {
            y += c.paragraph(y, "IMEI показан частично");
        }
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
        let _ = (x, content_y);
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
        self.shown().model
    }

    fn shown(&self) -> AboutInfo {
        match self.view {
            AboutView::Normal => self.info.clone(),
            AboutView::Empty => empty_info(),
            AboutView::Long => {
                let mut info = self.info.clone();
                info.model = LONG_MODEL.to_string();
                info.cpu = LONG_CPU.to_string();
                info.hostname = LONG_HOST.to_string();
                info
            }
        }
    }

    pub fn refresh(&mut self) {
        if self.live && !demo_mode() {
            self.info = about::read_about();
        }
    }

    fn lines(&self) -> Vec<String> {
        let info = self.shown();
        let imei = imei_for_row(&info.imei_masked);
        let (visible, matrix) = screen_values(&info.display);
        let mut v = vec![
            "Информация".to_string(),
            "Устройство".into(),
            info.model,
            "Процессор".into(),
            info.cpu,
            "Память".into(),
            info.ram,
            "Экран".into(),
            visible,
            "Графика".into(),
            info.gpu,
            "Ядро".into(),
            info.kernel,
            "Система".into(),
            info.pretty,
            "Версия".into(),
            info.version,
            "Имя устройства".into(),
            info.hostname,
            "IMEI".into(),
            imei.clone(),
        ];
        if let Some(m) = matrix {
            let at = v.iter().position(|s| s == "Графика").unwrap_or(v.len());
            v.insert(at, "Матрица".into());
            v.insert(at + 1, m);
        }
        if matches!(self.view, AboutView::Empty) {
            v.insert(1, "Сведений нет".into());
        }
        if imei != "—" {
            v.push("IMEI показан частично".into());
        }
        v
    }
}

/// Честный «Экран»: видимая панель оболочки (n9_gfx::panel), а физическую матрицу
/// от ядра («Матрица») показываем отдельно, если она отличается. Нет данных — «—».
pub fn screen_values(kernel_size: &str) -> (String, Option<String>) {
    if kernel_size == "—" {
        return ("—".into(), None);
    }
    let visible = format!("{}\u{00d7}{}", n9_gfx::panel::PANEL_W, n9_gfx::panel::PANEL_H);
    if visible == kernel_size {
        (visible, None)
    } else {
        (visible, Some(kernel_size.to_string()))
    }
}

fn info_row(c: &mut Canvas, y: f32, title: &str, value: &str) -> f32 {
    c.row(
        y,
        &Row {
            icon_bg: theme::GREY,
            glyph: '\0',
            title,
            subtitle: Some(value),
            trailing: None,
            chevron: false,
        },
    )
}

fn empty_info() -> AboutInfo {
    let d = "—".to_string();
    AboutInfo {
        model: d.clone(),
        kernel: d.clone(),
        pretty: d.clone(),
        version: d.clone(),
        hostname: d.clone(),
        imei_masked: d.clone(),
        cpu: d.clone(),
        ram: d.clone(),
        display: d.clone(),
        gpu: d,
    }
}

/// Пустое и «недоступно» → «—». Сплошные цифры ещё раз маскируются и сырыми не рисуются.
fn imei_for_row(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() || t == "—" || t == "недоступно" {
        return "—".into();
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        let masked = crate::modem::mask_imei(t);
        if masked == "недоступно" || masked.chars().all(|c| c.is_ascii_digit()) {
            return "—".into();
        }
        return masked;
    }
    t.to_string()
}

fn demo_mode() -> bool {
    std::env::var_os("N9_DUMP").is_some() || std::env::var_os("N9_DEMO").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_is_one_screen() {
        let mut page = AboutPage::demo();
        assert_eq!(page.summary(), "Meizu Note 9");
        assert_eq!(page.title(), "О телефоне");
        assert!(page.info.pretty.contains("Arch"));
        assert!(!page.info.kernel.is_empty());
        assert!(!page.info.hostname.is_empty());
        assert!(page.info.imei_masked.contains('•'));
        assert!(page.info.imei_masked.ends_with("1234"));
        assert_eq!(imei_for_row("123456789012345"), "•••••••••••2345");
        assert_eq!(imei_for_row(""), "—");
        assert_eq!(imei_for_row("недоступно"), "—");
        assert_eq!(page.info.cpu, "Kryo 470, 8 ядер");
        assert_eq!(page.info.ram, "4,0 ГБ");
        assert_eq!(page.info.display, "1080×2340");
        assert_eq!(page.info.gpu, "freedreno");
        assert!(!page.on_back());
        page.show("anything");
        assert_eq!(page.summary(), "Meizu Note 9");
        assert_eq!(page.title(), "О телефоне");
        assert!(!page.wants_keyboard());
        assert!(!page.keyboard_secret());
    }

    #[test]
    fn screen_is_visible_panel_not_native() {
        assert_eq!(screen_values("1080×2340"), ("1080×2244".into(), Some("1080×2340".into())));
        assert_eq!(screen_values("1080×2244"), ("1080×2244".into(), None));
        assert_eq!(screen_values("—"), ("—".into(), None));
        assert!(AboutPage::demo().lines().iter().any(|s| s == "1080×2244"));
    }

    #[test]
    fn long_model_and_empty_section() {
        let mut page = AboutPage::demo();
        page.show("long");
        let shown = page.shown();
        assert!(shown.model.chars().count() > 70);
        assert!(shown.cpu.chars().count() > 70);
        assert!(shown.hostname.chars().count() > 70);
        assert!(shown.model.chars().any(|c| !c.is_ascii()));
        let long_lines = page.lines();
        assert!(long_lines.iter().any(|s| s == "Информация"));
        assert!(long_lines.iter().any(|s| s == "IMEI показан частично"));
        page.show("empty");
        let empty = page.shown();
        for field in [
            empty.model.as_str(),
            empty.cpu.as_str(),
            empty.ram.as_str(),
            empty.display.as_str(),
            empty.gpu.as_str(),
            empty.kernel.as_str(),
            empty.pretty.as_str(),
            empty.version.as_str(),
            empty.hostname.as_str(),
            empty.imei_masked.as_str(),
        ] {
            assert_eq!(field, "—");
        }
        let lines = page.lines();
        assert_eq!(lines.iter().filter(|s| s.as_str() == "Сведений нет").count(), 1);
        assert!(lines.iter().any(|s| s == "Информация"));
        assert!(!lines.iter().any(|s| s.contains("недоступно")));
        assert!(!lines.iter().any(|s| s == "IMEI показан частично"));
        page.show("");
        assert_eq!(page.summary(), "Meizu Note 9");
        assert_eq!(page.shown().cpu, "Kryo 470, 8 ядер");
        page.show("unknown");
        assert_eq!(page.shown().model, "Meizu Note 9");
        assert_ne!(page.shown().model, "—");
    }
}
