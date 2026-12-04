//! Страница «Хранилище». Один экран. Снимки только читаются, кнопки удаления нет.

use crate::nav::Effect;
use crate::storage::{self, Snap, StorageSnapshot, Volume};
use crate::theme;
use crate::widgets::{Canvas, Row, HEADER_H, PAD};
use n9_gfx::{Align, Color, Rect, TextStyle};

const BAR_H: f32 = 28.0;
const LONG_VOL: &str = "Внутренняя память с очень длинной русской меткой тома для проверки обрезки многоточием внутри карточки хранилища";
const LONG_SNAP: &str = "Снимок перед большим обновлением с очень длинным русским именем которое не помещается в одну строку ряда хранилища";

#[derive(Clone, Copy, PartialEq, Eq)]
enum StorView {
    Normal,
    Long,
    Empty,
}

pub struct StoragePage {
    data: StorageSnapshot,
    live: bool,
    view: StorView,
}

impl StoragePage {
    pub fn demo() -> Self {
        Self {
            data: StorageSnapshot {
                volumes: vec![Volume {
                    mount: "/".to_string(),
                    fs: "btrfs".to_string(),
                    total: 64_000_000_000,
                    used: 22_000_000_000,
                    avail: 42_000_000_000,
                }],
                snaps: vec![
                    Snap {
                        id: "20261025-090000-pacman-перед-большим-обновлением-системы".into(),
                        path: ".snapshots/20261025-090000-pacman-перед-большим-обновлением-системы".into(),
                    },
                    Snap {
                        id: "20261024-183000-ручной-снимок-с-очень-длинным-именем-btrfs".into(),
                        path: ".snapshots/20261024-183000-ручной-снимок-с-очень-длинным-именем-btrfs".into(),
                    },
                ],
                error: String::new(),
            },
            live: false,
            view: StorView::Normal,
        }
    }

    pub fn live() -> Self {
        if demo_mode() {
            return Self::demo();
        }
        Self { data: storage::read_storage(), live: true, view: StorView::Normal }
    }

    /// `"long"` — длинная метка или снимок, «Файловая система» целиком.
    /// `"empty"` — «Дисков нет», полоса не полная. Иное — обычный экран.
    pub fn show(&mut self, view: &str) {
        self.view = match view {
            "long" => StorView::Long,
            "empty" => StorView::Empty,
            _ => StorView::Normal,
        };
    }

    pub fn title(&self) -> String {
        "Хранилище".to_string()
    }

    pub fn on_back(&mut self) -> bool {
        false
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        if self.view == StorView::Empty {
            return c.empty(0.0, "Дисков нет");
        }
        let vol = usable(&self.data.volumes).cloned();
        let titles = self.snap_names();
        let err = self.data.error.clone();
        if vol.is_none() && titles.is_empty() {
            return c.empty(0.0, "Нет данных о диске");
        }
        let mut y = 8.0;
        if let Some(v) = &vol {
            y += draw_usage_card(c, y, v, self.card_title());
            y += 8.0;
            let free = storage::format_bytes(v.avail);
            y += c.kv(y, "Файловая система", &v.fs);
            y += c.kv(y, "Свободно", &free);
        } else {
            y += c.empty(y, "Нет данных о диске");
            if !err.is_empty() {
                y += c.paragraph(y, &err);
            }
        }
        y += c.section(y, "Снимки");
        if titles.is_empty() {
            y += c.paragraph(y, "Снимков нет");
        }
        for title in &titles {
            y += c.row(
                y,
                &Row {
                    icon_bg: theme::ORANGE,
                    glyph: theme::STORAGE,
                    title,
                    subtitle: Some("только чтение"),
                    trailing: None,
                    chevron: false,
                },
            );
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
        if self.view == StorView::Empty {
            return "Дисков нет".into();
        }
        match usable(&self.data.volumes) {
            Some(v) => storage::usage_label(v.used, v.total),
            None => "Нет данных".to_string(),
        }
    }

    fn card_title(&self) -> &str {
        if self.view == StorView::Long {
            LONG_VOL
        } else {
            "Внутренняя память"
        }
    }

    fn snap_names(&self) -> Vec<String> {
        let mut titles: Vec<String> = self.data.snaps.iter().map(|s| snap_title(&s.path).to_string()).collect();
        if self.view == StorView::Long {
            if titles.is_empty() {
                titles.push(LONG_SNAP.to_string());
            } else {
                titles[0] = LONG_SNAP.to_string();
            }
        }
        titles
    }

    /// Полоса занятого места. Пустой вид и нулевой объём — не полная.
    fn bar_full(&self) -> bool {
        if self.view == StorView::Empty {
            return false;
        }
        match usable(&self.data.volumes) {
            Some(v) if v.total > 0 => storage::used_fraction(v.used, v.total) >= 1.0 - f32::EPSILON,
            _ => false,
        }
    }

    fn lines(&self) -> Vec<String> {
        if self.view == StorView::Empty {
            return vec!["Дисков нет".into()];
        }
        let mut v = Vec::new();
        if let Some(vol) = usable(&self.data.volumes) {
            v.push(self.card_title().to_string());
            v.push(storage::usage_label(vol.used, vol.total));
            v.push("Файловая система".into());
            v.push(vol.fs.clone());
            v.push("Свободно".into());
            v.push(storage::format_bytes(vol.avail));
        } else {
            v.push("Нет данных о диске".into());
        }
        v.push("Снимки".into());
        let titles = self.snap_names();
        if titles.is_empty() {
            v.push("Снимков нет".into());
        }
        for t in titles {
            v.push(t);
            v.push("только чтение".into());
        }
        v
    }

    pub fn refresh(&mut self) {
        if self.live && !demo_mode() {
            self.data = storage::read_storage();
        }
    }
}

fn usable(vols: &[Volume]) -> Option<&Volume> {
    vols.iter()
        .find(|v| v.mount == "/" && v.total > 0)
        .or_else(|| vols.iter().find(|v| v.total > 0))
}

fn card_height() -> f32 {
    14.0 + 22.0 + 10.0 + BAR_H + 8.0 + 20.0 + 14.0
}

fn paint(rgb: [u8; 3]) -> Color {
    let rgb = theme::live(rgb);
    Color::rgba(rgb[0], rgb[1], rgb[2], 255)
}

fn accent() -> Color {
    // live() не меняет PRIMARY.
    Color::rgba(theme::PRIMARY[0], theme::PRIMARY[1], theme::PRIMARY[2], 255)
}

/// Карточка: фон SURFACE, дорожка TILE_OFF, заливка PRIMARY на долю used/total.
/// `total == 0` полосу не рисует (не как полную).
fn draw_usage_card(c: &mut Canvas, y: f32, v: &Volume, title: &str) -> f32 {
    let h = card_height();
    if v.total == 0 {
        return h;
    }
    let vy = y - c.scroll + HEADER_H;
    let card_w = (c.vw - 2.0 * PAD).max(0.0);
    if card_w > 1.0 && vy + h > HEADER_H && vy < c.vh {
        let card = Rect::new(PAD, vy, card_w, h);
        c.cv.rrect(card, 16.0, paint(theme::SURFACE));
        let stroke = (1.5 / c.cv.scale.max(0.1)).clamp(0.4, 1.5);
        c.cv.stroke_rrect(card, 16.0, stroke, paint(theme::TILE_OFF));
        let inner_w = (card_w - 32.0).max(0.0);
        let title_st = TextStyle::medium(theme::dp_text(16.0), paint(theme::TEXT));
        c.cv.text_in(Rect::new(PAD + 16.0, vy + 14.0, inner_w, 22.0), title, &title_st, Align::Left);
        let bar_x = PAD + 16.0;
        let bar_y = vy + 14.0 + 22.0 + 10.0;
        if inner_w > 0.0 {
            c.cv.rect(Rect::new(bar_x, bar_y, inner_w, BAR_H), paint(theme::TILE_OFF));
            let frac = storage::used_fraction(v.used, v.total).clamp(0.0, 1.0);
            let fw = (inner_w * frac).clamp(0.0, inner_w);
            if fw > 0.0 {
                c.cv.rect(Rect::new(bar_x, bar_y, fw, BAR_H), accent());
            }
        }
        let cap = storage::usage_label(v.used, v.total);
        let cap_st = TextStyle::regular(theme::dp_text(14.0), paint(theme::TEXT_DIM));
        c.cv.text_in(
            Rect::new(PAD + 16.0, bar_y + BAR_H + 8.0, inner_w, 20.0),
            &cap,
            &cap_st,
            Align::Left,
        );
    }
    h
}

fn snap_title(path: &str) -> &str {
    let p = path.trim_end_matches('/');
    match p.rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => name,
        _ => p,
    }
}

fn demo_mode() -> bool {
    std::env::var_os("N9_DUMP").is_some() || std::env::var_os("N9_DEMO").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_screen_summary() {
        let mut page = StoragePage::demo();
        assert_eq!(page.summary(), "22,0 ГБ из 64,0 ГБ");
        assert_eq!(page.title(), "Хранилище");
        assert!(!page.on_back());
        page.show("list");
        page.show("anything");
        assert!(!page.on_back());
        assert!(!page.wants_keyboard());
        assert!(!page.keyboard_secret());
        assert_eq!(page.data.snaps.len(), 2);
        assert!(page.data.snaps.iter().any(|s| snap_title(&s.path).chars().count() > 24));
        assert!(!page.bar_full());
        assert!(page.lines().iter().any(|s| s == "btrfs"));
        assert!(page.lines().iter().any(|s| s.contains("ГБ")));
    }

    #[test]
    fn long_keeps_fs_word_and_empty_has_no_bar() {
        let mut page = StoragePage::demo();
        page.show("long");
        let lines = page.lines();
        assert!(lines.iter().any(|s| s.chars().count() >= 70));
        assert!(lines.iter().any(|s| s.chars().count() >= 70 && s != "Файловая система"));
        let fs = lines.iter().position(|s| s == "Файловая система").expect("ключ");
        assert_eq!(lines[fs], "Файловая система");
        assert_eq!(lines[fs + 1], "btrfs");
        assert!(!lines[fs + 1].contains("система"));
        assert!(lines[fs].contains("система"));
        assert!(!lines[fs].contains('…'));
        page.show("empty");
        let blob = page.lines().join("\n");
        assert!(blob.contains("Дисков нет"));
        assert!(!page.bar_full());
        assert!(!blob.contains("недоступно"));
        assert!(!blob.contains("Удаление снимков"));
        page.show("");
        assert!(page.lines().iter().any(|s| s == "btrfs"));
        assert!(page.lines().iter().any(|s| s == "Внутренняя память"));
        assert_eq!(page.summary(), "22,0 ГБ из 64,0 ГБ");
        page.show("other");
        assert_ne!(page.summary(), "Дисков нет");
    }
}
