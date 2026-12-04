// Живой стол: значки, компактный список и дерево (вид как у Dolphin, код свой).
// Модуль подключает ui.rs через #[path]. Часы и байты в строку здесь не из sysfs.

use super::desk_types::{clamp_icon, LiveView, Node, SortKey, ROW_H};
use crate::draw::{Cv, Font, Fonts, BZ_ACCENT, BZ_BG, BZ_BORDER, BZ_ON, BZ_TEXT, BZ_TEXT2, BZ_TILE};
use std::cmp::Ordering;

const SIZE_COL: f32 = 88.0;
const DATE_COL: f32 = 72.0;
pub const STATUS_H: f32 = 28.0;
const HEADER_H: f32 = 48.0;
/// Детей глубже этого уровня не запрашиваем (`depth > 6`).
const MAX_DEPTH: i32 = 6;

#[derive(Clone, Debug)]
pub struct Model {
    pub view: LiveView,
    pub sort: SortKey,
    pub asc: bool,
    /// Кегль значка текущего вида, 16..=256.
    pub icon_px: f32,
    pub px_icons: f32,
    pub px_compact: f32,
    pub px_tree: f32,
    pub expanded: Vec<String>,
    pub scroll: f32,
    pub root_label: String,
}

impl Model {
    pub fn new() -> Self {
        Self {
            view: LiveView::Icons,
            sort: SortKey::Name,
            asc: true,
            icon_px: 48.0,
            px_icons: 48.0,
            px_compact: 32.0,
            px_tree: 22.0,
            expanded: Vec::new(),
            scroll: 0.0,
            root_label: String::new(),
        }
    }

    pub fn set_view(&mut self, v: LiveView) {
        let saved = clamp_icon(self.icon_px);
        write_px(self, self.view, saved);
        self.view = v;
        let loaded = clamp_icon(read_px(self, v));
        write_px(self, v, loaded);
        self.icon_px = loaded;
    }

    /// Умножает кегль текущего вида и зажимает в 16..=256. Чужие виды не трогает.
    pub fn scale_by(&mut self, factor: f32) {
        let next = clamp_icon(self.icon_px * factor);
        self.icon_px = next;
        write_px(self, self.view, next);
    }

    /// Новый кегль текущего вида при щипке. Верхняя видимая строка остаётся
    /// на месте: scroll пересчитывается по доле строки при смене колонок и высоты.
    pub fn rescale(&mut self, px: f32, width: f32) {
        let old_rh = row_h(self);
        let old_cols = columns(self, width);
        let next = clamp_icon(px);
        self.icon_px = next;
        write_px(self, self.view, next);
        let new_rh = row_h(self);
        let new_cols = columns(self, width);
        if old_rh > 1.0 && self.scroll.is_finite() && self.scroll > 0.0 {
            let line = self.scroll / old_rh;
            let item = line * old_cols as f32;
            self.scroll = (item / new_cols.max(1) as f32 * new_rh).max(0.0);
        }
    }

    pub fn toggle_expand(&mut self, path: &str) {
        if let Some(i) = self.expanded.iter().position(|p| p == path) {
            self.expanded.remove(i);
        } else {
            self.expanded.push(path.to_string());
        }
    }
}

fn read_px(m: &Model, v: LiveView) -> f32 {
    match v {
        LiveView::Icons => m.px_icons,
        LiveView::Compact => m.px_compact,
        LiveView::Tree => m.px_tree,
    }
}

fn write_px(m: &mut Model, v: LiveView, px: f32) {
    match v {
        LiveView::Icons => m.px_icons = px,
        LiveView::Compact => m.px_compact = px,
        LiveView::Tree => m.px_tree = px,
    }
}

/// Кегль значка того вида, который сейчас на экране.
fn current_px(m: &Model) -> f32 {
    match m.view {
        LiveView::Icons => m.icon_px,
        LiveView::Compact => m.px_compact,
        LiveView::Tree => m.px_tree,
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub name: String,
    pub path: String,
    pub depth: i32,
    pub is_dir: bool,
    pub icon: String,
    pub size_label: String,
    pub date_label: String,
    pub expanded: bool,
    pub is_app: bool,
}

pub struct Flat {
    pub rows: Vec<Row>,
    pub apps: Vec<Row>,
}

pub struct Hit {
    pub key: String,
    pub toggle: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Подпись mtime: «Сегодня», «Вчера» или `DD.MM`. День — UTC (`mtime / 86400`), без системных часов.
pub fn date_label(mtime: i64, today_y: i32, today_m: u32, today_d: u32) -> String {
    let day = mtime.div_euclid(86_400);
    let today = civil_to_unix_days(today_y, today_m, today_d);
    if day == today {
        return "Сегодня".to_string();
    }
    if today.checked_sub(1) == Some(day) {
        return "Вчера".to_string();
    }
    let (_y, m, d) = civil_from_unix_days(day);
    format!("{d:02}.{m:02}")
}

pub fn row_h(model: &Model) -> f32 {
    match model.view {
        LiveView::Icons => model.icon_px + 36.0,
        LiveView::Compact => (model.px_compact + 16.0).max(ROW_H),
        LiveView::Tree => (model.px_tree + 20.0).max(ROW_H),
    }
}

const VIEW_KEYS: [(&str, LiveView); 3] = [("icons", LiveView::Icons), ("compact", LiveView::Compact), ("tree", LiveView::Tree)];
const SORT_KEYS: [(&str, SortKey); 4] =
    [("name", SortKey::Name), ("type", SortKey::Type), ("date", SortKey::Date), ("size", SortKey::Size)];

/// Вид, масштабы по видам, сортировка и позиция прокрутки одним текстом `ключ=значение`.
pub fn state_to_text(m: &Model) -> String {
    let view = VIEW_KEYS.iter().find(|(_, v)| *v == m.view).map(|(k, _)| *k).unwrap_or("icons");
    let sort = SORT_KEYS.iter().find(|(_, v)| *v == m.sort).map(|(k, _)| *k).unwrap_or("name");
    let (pi, pc, pt) = (clamp_icon(read_px(m, LiveView::Icons)), clamp_icon(read_px(m, LiveView::Compact)), clamp_icon(read_px(m, LiveView::Tree)));
    let scroll = if m.scroll.is_finite() { m.scroll.max(0.0) } else { 0.0 };
    format!(
        "view={view}\npx_icons={pi:.1}\npx_compact={pc:.1}\npx_tree={pt:.1}\nsort={sort}\nasc={}\nscroll={scroll:.0}\n",
        u8::from(m.asc)
    )
}

/// Читает то, что понял; мусор и чужие ключи пропускает. Масштаб зажимается в 16..=256.
pub fn state_from_text(m: &mut Model, txt: &str) {
    for line in txt.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        let num = v.parse::<f32>().ok().filter(|n| n.is_finite());
        match k.trim() {
            "view" => {
                if let Some((_, view)) = VIEW_KEYS.iter().find(|(n, _)| *n == v) {
                    m.view = *view;
                }
            }
            "px_icons" => {
                if let Some(n) = num {
                    m.px_icons = clamp_icon(n);
                }
            }
            "px_compact" => {
                if let Some(n) = num {
                    m.px_compact = clamp_icon(n);
                }
            }
            "px_tree" => {
                if let Some(n) = num {
                    m.px_tree = clamp_icon(n);
                }
            }
            "sort" => {
                if let Some((_, s)) = SORT_KEYS.iter().find(|(n, _)| *n == v) {
                    m.sort = *s;
                }
            }
            "asc" => m.asc = v != "0",
            "scroll" => {
                if let Some(n) = num {
                    m.scroll = n.max(0.0);
                }
            }
            _ => {}
        }
    }
    m.icon_px = clamp_icon(read_px(m, m.view));
}

/// Icons: `floor(width / (icon_px + 36))`, не меньше 1. Compact и Tree — одна колонка.
pub fn columns(model: &Model, width: f32) -> usize {
    if model.view != LiveView::Icons {
        return 1;
    }
    let cell = model.icon_px + 36.0;
    if !width.is_finite() || !cell.is_finite() || cell <= 1.0 {
        return 1;
    }
    let n = (width / cell).floor();
    if !n.is_finite() || n < 1.0 {
        1
    } else {
        (n as u32).clamp(1, 10_000) as usize
    }
}

/// «10 папок, 3 файла (27,7 КиБ)». Числа — корень, не раскрытые ветки.
pub fn status_of(folders: usize, files: usize, bytes: u64) -> String {
    format!(
        "{folders} {}, {files} {} ({})",
        ru(folders, "папка", "папки", "папок"),
        ru(files, "файл", "файла", "файлов"),
        human_size(bytes)
    )
}

pub fn flatten(
    model: &Model,
    nodes: &[Node],
    apps: &[Node],
    kids: &dyn Fn(&str) -> Vec<Node>,
    today: (i32, u32, u32),
) -> Flat {
    let mut rows = Vec::new();
    let mut stack = Vec::new();
    walk(&mut rows, model, nodes, 0, kids, today, &mut stack);
    let apps = apps.iter().map(|n| make_row(n, 0, false, today, true)).collect();
    Flat { rows, apps }
}

fn walk(
    rows: &mut Vec<Row>,
    model: &Model,
    nodes: &[Node],
    depth: i32,
    kids: &dyn Fn(&str) -> Vec<Node>,
    today: (i32, u32, u32),
    stack: &mut Vec<String>,
) {
    let mut level = nodes.to_vec();
    sort_level(model, &mut level);
    for n in level {
        let open = n.is_dir
            && depth <= MAX_DEPTH
            && model.expanded.iter().any(|p| p == &n.path)
            && !stack.iter().any(|p| p == &n.path);
        rows.push(make_row(&n, depth, open, today, false));
        if open {
            stack.push(n.path.clone());
            let children = kids(&n.path);
            walk(rows, model, &children, depth + 1, kids, today, stack);
            stack.pop();
        }
    }
}

fn make_row(n: &Node, depth: i32, expanded: bool, today: (i32, u32, u32), force_app: bool) -> Row {
    Row {
        key: n.key.clone(),
        name: n.name.clone(),
        path: n.path.clone(),
        depth,
        is_dir: n.is_dir,
        icon: n.icon.clone(),
        size_label: size_of(n),
        date_label: date_label(n.mtime, today.0, today.1, today.2),
        expanded,
        is_app: force_app || n.is_app,
    }
}

fn sort_level(model: &Model, nodes: &mut [Node]) {
    nodes.sort_by(|a, b| cmp_node(model, a, b));
}

fn cmp_node(model: &Model, a: &Node, b: &Node) -> Ordering {
    // У типа каталоги всегда выше файлов: стрелка asc их не переставляет (как folders-first).
    if model.sort == SortKey::Type && a.is_dir != b.is_dir {
        return if a.is_dir { Ordering::Less } else { Ordering::Greater };
    }
    let ord = match model.sort {
        SortKey::Size => a.size.cmp(&b.size).then_with(|| cmp_name(&a.name, &b.name)),
        SortKey::Date => a.mtime.cmp(&b.mtime).then_with(|| cmp_name(&a.name, &b.name)),
        SortKey::Name | SortKey::Type => cmp_name(&a.name, &b.name),
    };
    if model.asc {
        ord
    } else {
        ord.reverse()
    }
}

fn cmp_name(a: &str, b: &str) -> Ordering {
    let (al, bl) = (a.to_lowercase(), b.to_lowercase());
    al.cmp(&bl).then_with(|| a.cmp(b))
}

fn size_of(n: &Node) -> String {
    if n.is_dir {
        count_phrase(n.children)
    } else {
        human_size(n.size)
    }
}

fn count_phrase(n: u32) -> String {
    let n = n as usize;
    format!("{n} {}", ru(n, "объект", "объекта", "объектов"))
}

fn ru<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let n100 = n % 100;
    if (11..15).contains(&n100) {
        return many;
    }
    match n100 % 10 {
        1 => one,
        2..=4 => few,
        _ => many,
    }
}

/// Размер как в колонке Dolphin: IEC, один знак, запятая. Байты без дроби.
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["Б", "КиБ", "МиБ", "ГиБ", "ТиБ", "ПиБ", "ЭиБ"];
    if bytes < 1024 {
        return format!("{bytes} Б");
    }
    let mut unit = 1u32;
    while (unit as usize) + 1 < UNITS.len() && iec_tenths(bytes, unit) >= 10_240 {
        unit += 1;
    }
    let tenths = iec_tenths(bytes, unit);
    let whole = tenths / 10;
    let frac = tenths % 10;
    format!("{whole},{frac} {}", UNITS[unit as usize])
}

/// `round(bytes / 1024^unit * 10)` без f64: половина вверх.
fn iec_tenths(bytes: u64, unit: u32) -> u64 {
    let div = 1024u128.pow(unit);
    let num = (bytes as u128) * 10 + div / 2;
    (num / div) as u64
}

/// Дни от 1970-01-01, григорианский календарь (Хиннант). Неверные месяц/день зажимаются.
fn civil_to_unix_days(y: i32, m: u32, d: u32) -> i64 {
    let m = (m as i128).clamp(1, 12);
    let d = (d as i128).clamp(1, 31);
    let mut y = y as i128;
    if m <= 2 {
        y -= 1;
    }
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719_468;
    days.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn civil_from_unix_days(day: i64) -> (i32, u32, u32) {
    let z = day as i128 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    if !(0..146_097).contains(&doe) {
        return (1970, 1, 1);
    }
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    let m = m.clamp(1, 12) as u32;
    let d = d.clamp(1, 31) as u32;
    let y = y.clamp(i32::MIN as i128, i32::MAX as i128) as i32;
    (y, m, d)
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    model: &Model,
    flat: &Flat,
    selected: &[String],
    app_strip_h: f32,
    folders: usize,
    files: usize,
    bytes: u64,
) -> Vec<Hit> {
    let mut hits = Vec::new();
    let w = cv.w();
    let h = cv.h();
    if !w.is_finite() || !h.is_finite() || w < 2.0 || h < 2.0 {
        return hits;
    }
    let top = super::BAR_H;
    let gest = super::GEST_H;
    let status_top = h - gest - STATUS_H;
    let bg_bot = (h - gest).max(top);
    cv.rect(0.0, top, w, (bg_bot - top).max(0.0), BZ_BG, 1.0);

    let strip_h = app_strip_height(model, app_strip_h, !flat.apps.is_empty());
    if strip_h > 0.0 {
        draw_apps(cv, fonts, icons, model, flat, selected, top, strip_h, w, &mut hits);
    }
    let mut content_top = top + strip_h;
    if model.view == LiveView::Tree {
        draw_header(cv, fonts, model, w, content_top);
        content_top += HEADER_H;
    }
    let content_bot = status_top.max(content_top);
    let scroll = if model.scroll.is_finite() { model.scroll } else { 0.0 };
    let ch = content_bot - content_top;
    if ch > 1.0 {
        cv.set_clip(Some([0.0, content_top, w, ch]));
        match model.view {
            LiveView::Icons => draw_icons(cv, fonts, icons, model, flat, selected, w, content_top, content_bot, scroll, &mut hits),
            LiveView::Compact => {
                draw_list(cv, fonts, icons, model, flat, selected, w, content_top, content_bot, scroll, false, &mut hits)
            }
            LiveView::Tree => {
                draw_list(cv, fonts, icons, model, flat, selected, w, content_top, content_bot, scroll, true, &mut hits)
            }
        }
        cv.set_clip(None);
    }
    if status_top < h && status_top + STATUS_H > top {
        cv.rect(0.0, status_top, w, STATUS_H, BZ_BG, 1.0);
        cv.rect(0.0, status_top, w, 1.0, BZ_BORDER, 1.0);
        let label = status_of(folders, files, bytes);
        // Справа 230 dp — переключатель вида (Значки / Компактно / Дерево).
        cv.txt_fit(&mut fonts.reg, 12.0, status_top + STATUS_H * 0.5, 12.0, &label, (w - 24.0 - 230.0).max(80.0), BZ_TEXT2, 1.0);
    }
    hits
}

fn app_strip_height(model: &Model, app_strip_h: f32, has_apps: bool) -> f32 {
    if !has_apps {
        return 0.0;
    }
    let icon = current_px(model).min(48.0).max(16.0);
    let natural = 4.0 + icon + 2.0 + 14.0 + 4.0;
    let asked = if app_strip_h.is_finite() { app_strip_h.max(0.0) } else { 0.0 };
    natural.max(ROW_H).max(asked)
}

#[allow(clippy::too_many_arguments)]
fn draw_apps(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    model: &Model,
    flat: &Flat,
    selected: &[String],
    y: f32,
    strip_h: f32,
    w: f32,
    hits: &mut Vec<Hit>,
) {
    cv.rect(0.0, y, w, strip_h, BZ_TILE, 1.0);
    cv.rect(0.0, y + strip_h - 1.0, w, 1.0, BZ_BORDER, 1.0);
    let icon_max = current_px(model).min(48.0).max(16.0);
    let (shown, cell, icon) = app_cells(flat.apps.len(), w, icon_max);
    let icon_cy = y + 4.0 + icon / 2.0;
    let text_cy = y + 4.0 + icon + 2.0 + 7.0;
    for (i, row) in flat.apps.iter().take(shown).enumerate() {
        let x = i as f32 * cell;
        if picked(selected, &row.key) {
            cv.rr(x + 3.0, y + 3.0, (cell - 6.0).max(1.0), (strip_h - 6.0).max(1.0), 12.0, BZ_ON, 1.0);
        }
        let cx = x + cell / 2.0;
        paint_icon(cv, fonts, icons, &row.icon, row.is_dir, true, cx, icon_cy, icon);
        cv.txt_fit_c(&mut fonts.reg, cx, text_cy, 11.0, &row.name, (cell - 6.0).max(8.0), BZ_TEXT, 1.0);
        hits.push(Hit { key: row.key.clone(), toggle: false, x, y, w: cell, h: strip_h });
    }
}

fn app_cells(n: usize, width: f32, icon: f32) -> (usize, f32, f32) {
    if n == 0 || !width.is_finite() || width < 8.0 {
        return (0, 0.0, icon);
    }
    let want = (icon + 28.0).max(64.0);
    let fit = (width / want).floor();
    let shown = if fit.is_finite() && fit >= 1.0 { (fit as usize).min(n) } else { 1.min(n) };
    let shown = shown.max(1).min(n);
    let cell = want.min(width / shown as f32).max(1.0);
    let icon_draw = icon.min((cell - 8.0).max(12.0)).min(48.0).max(12.0);
    (shown, cell, icon_draw)
}

fn draw_header(cv: &mut Cv, fonts: &mut Fonts, model: &Model, w: f32, y: f32) {
    cv.rect(0.0, y, w, HEADER_H, BZ_TILE, 1.0);
    cv.rect(0.0, y + HEADER_H - 1.0, w, 1.0, BZ_BORDER, 1.0);
    let cy = y + HEADER_H * 0.5;
    let (size_right, date_right) = col_rights(w);
    let arrow = if model.asc { "arrow_upward" } else { "arrow_downward" };
    let name_active = matches!(model.sort, SortKey::Name | SortKey::Type);
    let name_c = if name_active { BZ_TEXT } else { BZ_TEXT2 };
    cv.txt(&mut fonts.med, 12.0, cy, 13.0, "Имя", name_c, 1.0);
    if name_active {
        let tw = cv.txt_w(&mut fonts.med, 13.0, "Имя");
        cv.ico(fonts, arrow, 12.0 + tw + 12.0, cy, 16.0, BZ_ACCENT, 1.0);
    }
    header_right(cv, fonts, "Размер", size_right, cy, model.sort == SortKey::Size, arrow);
    header_right(cv, fonts, "Дата", date_right, cy, model.sort == SortKey::Date, arrow);
}

fn header_right(cv: &mut Cv, fonts: &mut Fonts, label: &str, right: f32, cy: f32, active: bool, arrow: &str) {
    let col = if active { BZ_TEXT } else { BZ_TEXT2 };
    if active {
        let tw = cv.txt_w(&mut fonts.med, 13.0, label);
        cv.ico(fonts, arrow, right - tw - 12.0, cy, 16.0, BZ_ACCENT, 1.0);
    }
    cv.txt_r(&mut fonts.med, right, cy, 13.0, label, col, 1.0);
}

fn col_rights(w: f32) -> (f32, f32) {
    let date_right = w - 8.0;
    let size_right = date_right - DATE_COL - 8.0;
    (size_right, date_right)
}

#[allow(clippy::too_many_arguments)]
fn draw_icons(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    model: &Model,
    flat: &Flat,
    selected: &[String],
    w: f32,
    top: f32,
    bot: f32,
    scroll: f32,
    hits: &mut Vec<Hit>,
) {
    let cols = columns(model, w).max(1);
    let rh = row_h(model);
    let cw = w / cols as f32;
    let px = current_px(model).max(1.0);
    for (i, row) in flat.rows.iter().enumerate() {
        let col = i % cols;
        let line = i / cols;
        let x = col as f32 * cw;
        let y = top + line as f32 * rh - scroll;
        if y >= bot {
            break;
        }
        if y + rh <= top {
            continue;
        }
        if picked(selected, &row.key) {
            cv.rr(x + 3.0, y + 2.0, (cw - 6.0).max(1.0), (rh - 6.0).max(1.0), 14.0, BZ_ON, 1.0);
        }
        let cx = x + cw / 2.0;
        let icon_cy = y + 4.0 + px / 2.0;
        paint_icon(cv, fonts, icons, &row.icon, row.is_dir, row.is_app, cx, icon_cy, px);
        let text_cy = (y + 4.0 + px + 14.0).min(y + rh - 10.0);
        cv.txt_fit_c(&mut fonts.reg, cx, text_cy, 12.0, &row.name, (cw - 8.0).max(8.0), BZ_TEXT, 1.0);
        push_box(hits, &row.key, false, x, y, cw, rh, top, bot);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_list(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    model: &Model,
    flat: &Flat,
    selected: &[String],
    w: f32,
    top: f32,
    bot: f32,
    scroll: f32,
    tree: bool,
    hits: &mut Vec<Hit>,
) {
    let rh = row_h(model);
    let px = current_px(model).min((rh - 8.0).max(12.0)).max(12.0);
    let (size_right, date_right) = col_rights(w);
    for (i, row) in flat.rows.iter().enumerate() {
        let y = top + i as f32 * rh - scroll;
        if y >= bot {
            break;
        }
        if y + rh <= top {
            continue;
        }
        let on = picked(selected, &row.key);
        if on {
            cv.rect(0.0, y, w, rh, BZ_ON, 1.0);
        } else if i % 2 == 1 {
            cv.rect(0.0, y, w, rh, BZ_TILE, 1.0);
        }
        let cy = y + rh / 2.0;
        if tree {
            draw_tree_row(cv, fonts, icons, row, y, cy, rh, w, px, size_right, date_right, top, bot, hits);
        } else {
            let ix = 12.0 + px / 2.0;
            paint_icon(cv, fonts, icons, &row.icon, row.is_dir, row.is_app, ix, cy, px);
            let text_x = 12.0 + px + 10.0;
            cv.txt_fit(&mut fonts.reg, text_x, cy, 15.0, &row.name, (w - text_x - 12.0).max(8.0), BZ_TEXT, 1.0);
            push_box(hits, &row.key, false, 0.0, y, w, rh, top, bot);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tree_row(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    row: &Row,
    y: f32,
    cy: f32,
    rh: f32,
    w: f32,
    px: f32,
    size_right: f32,
    date_right: f32,
    top: f32,
    bot: f32,
    hits: &mut Vec<Hit>,
) {
    let depth = row.depth.max(0) as f32;
    let toggle_x = 4.0 + depth * 16.0;
    let toggle_w = 32.0;
    let text_x = toggle_x + toggle_w;
    if row.is_dir {
        let glyph = if row.expanded { "expand_more" } else { "chevron_right" };
        cv.ico(fonts, glyph, toggle_x + toggle_w / 2.0, cy, 22.0, BZ_TEXT2, 1.0);
        push_box(hits, &row.key, true, toggle_x, y, toggle_w, rh, top, bot);
        if toggle_x > 1.0 {
            push_box(hits, &row.key, false, 0.0, y, toggle_x, rh, top, bot);
        }
        push_box(hits, &row.key, false, text_x, y, (w - text_x).max(1.0), rh, top, bot);
    } else {
        push_box(hits, &row.key, false, 0.0, y, w, rh, top, bot);
    }
    let icon_cx = text_x + px / 2.0;
    paint_icon(cv, fonts, icons, &row.icon, row.is_dir, row.is_app, icon_cx, cy, px);
    let name_x = icon_cx + px / 2.0 + 8.0;
    let name_max = (size_right - SIZE_COL - name_x - 6.0).max(8.0);
    cv.txt_fit(&mut fonts.reg, name_x, cy, 15.0, &row.name, name_max, BZ_TEXT, 1.0);
    txt_fit_r(cv, &mut fonts.reg, size_right, cy, 12.0, &row.size_label, SIZE_COL - 4.0, BZ_TEXT);
    txt_fit_r(cv, &mut fonts.reg, date_right, cy, 12.0, &row.date_label, DATE_COL - 2.0, BZ_TEXT2);
}

#[allow(clippy::too_many_arguments)]
fn txt_fit_r(cv: &mut Cv, font: &mut Font, right: f32, cy: f32, size: f32, s: &str, maxw: f32, c: crate::draw::Rgb) {
    let maxw = maxw.max(4.0);
    let tw = cv.txt_w(font, size, s);
    if tw <= maxw {
        cv.txt_r(font, right, cy, size, s, c, 1.0);
    } else {
        cv.txt_fit(font, right - maxw, cy, size, s, maxw, c, 1.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_icon(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    name: &str,
    is_dir: bool,
    is_app: bool,
    cx: f32,
    cy: f32,
    size: f32,
) {
    if size < 1.0 {
        return;
    }
    if let Some(path) = icons.place(name) {
        cv.app_icon_c(&path, cx, cy, size, 1.0);
        return;
    }
    let fallback = if is_app {
        "apps"
    } else if is_dir {
        "folder"
    } else {
        "insert_drive_file"
    };
    let theme = name.is_empty() || name.contains('-') || name.contains('.') || name.contains('/');
    let material = if theme { fallback } else { name };
    let tint = if is_dir { BZ_ACCENT } else { BZ_TEXT2 };
    cv.ico(fonts, material, cx, cy, size * 0.86, tint, 1.0);
}

fn picked(selected: &[String], key: &str) -> bool {
    selected.iter().any(|k| k == key)
}

#[allow(clippy::too_many_arguments)]
fn push_box(hits: &mut Vec<Hit>, key: &str, toggle: bool, x: f32, y: f32, w: f32, h: f32, top: f32, bot: f32) {
    if w < 1.0 || h < 1.0 {
        return;
    }
    let y1 = y.max(top);
    let y2 = (y + h).min(bot);
    if y2 - y1 < 1.0 {
        return;
    }
    hits.push(Hit { key: key.to_string(), toggle, x, y: y1, w, h: y2 - y1 });
}

#[cfg(test)]
mod tests {
    use super::super::desk_types::{LiveView, Node, SortKey};
    use super::*;

    fn leap(y: i32) -> bool {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    }

    /// Независимый отсчёт дней от 1970-01-01 (не алгоритм Хиннанта).
    fn ref_unix_day(y: i32, m: u32, d: u32) -> i64 {
        assert!(y >= 1970 && (1..=12).contains(&m) && (1..=31).contains(&d));
        let mut days = 0i64;
        for year in 1970..y {
            days += if leap(year) { 366 } else { 365 };
        }
        const MD: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        for month in 1..m {
            days += MD[(month as usize) - 1];
            if month == 2 && leap(y) {
                days += 1;
            }
        }
        days + d as i64 - 1
    }

    #[allow(clippy::too_many_arguments)]
    fn sample(key: &str, name: &str, path: &str, is_dir: bool, size: u64, mtime: i64, children: u32) -> Node {
        Node {
            key: key.into(),
            name: name.into(),
            path: path.into(),
            is_dir,
            is_app: false,
            mime: String::new(),
            icon: if is_dir { "folder".into() } else { "description".into() },
            size,
            mtime,
            color: None,
            children,
        }
    }

    #[test]
    fn date_label_today_yesterday_and_other() {
        let today = ref_unix_day(2026, 10, 25);
        assert_eq!(today, 20_751);
        let t0 = today * 86_400;
        assert_eq!(date_label(t0, 2026, 10, 25), "Сегодня");
        assert_eq!(date_label(t0 + 3_600, 2026, 10, 25), "Сегодня");
        assert_eq!(date_label(t0 - 86_400, 2026, 10, 25), "Вчера");
        assert_eq!(date_label(t0 - 1, 2026, 10, 25), "Вчера");
        assert_eq!(date_label(t0 - 2 * 86_400, 2026, 10, 25), "23.10");
        assert_eq!(date_label(ref_unix_day(2026, 1, 5) * 86_400, 2026, 10, 25), "05.01");
        assert_eq!(date_label(0, 1970, 1, 1), "Сегодня");
        assert_eq!(date_label(-1, 1970, 1, 1), "Вчера");
        assert_eq!(date_label(-86_400, 1970, 1, 1), "Вчера");
        assert_eq!(date_label(-2 * 86_400, 1970, 1, 1), "30.12");
        assert!(!date_label(i64::MIN, 2026, 10, 25).is_empty());
        assert!(!date_label(i64::MAX, 2026, 10, 25).is_empty());
    }

    #[test]
    fn scale_stays_in_range_and_views_keep_own_px() {
        let mut m = Model::new();
        assert_eq!(m.view, LiveView::Icons);
        assert_eq!(m.sort, SortKey::Name);
        assert!(m.asc);
        assert_eq!(m.icon_px, 48.0);
        assert_eq!(m.px_compact, 32.0);
        assert_eq!(m.px_tree, 22.0);
        m.scale_by(10.0);
        assert_eq!(m.icon_px, 256.0);
        assert_eq!(m.px_icons, 256.0);
        assert_eq!(m.px_compact, 32.0);
        m.scale_by(0.001);
        assert_eq!(m.icon_px, 16.0);
        assert_eq!(m.px_icons, 16.0);
        m.set_view(LiveView::Compact);
        assert_eq!(m.icon_px, 32.0);
        assert_eq!(m.px_icons, 16.0);
        m.scale_by(3.0);
        assert_eq!(m.px_compact, 96.0);
        assert_eq!(m.icon_px, 96.0);
        assert_eq!(m.px_icons, 16.0);
        assert_eq!(m.px_tree, 22.0);
        m.set_view(LiveView::Tree);
        assert_eq!(m.icon_px, 22.0);
        assert_eq!(m.px_compact, 96.0);
        m.scale_by(2.0);
        assert_eq!(m.px_tree, 44.0);
        m.set_view(LiveView::Icons);
        assert_eq!(m.icon_px, 16.0);
        assert_eq!(m.px_compact, 96.0);
        assert_eq!(m.px_tree, 44.0);
        m.scale_by(f32::NAN);
        assert!((16.0..=256.0).contains(&m.icon_px));
        assert_eq!(m.px_compact, 96.0);
    }

    #[test]
    fn icon_columns_and_row_h() {
        let mut m = Model::new();
        assert!(columns(&m, 393.0) > 1);
        m.icon_px = 256.0;
        assert_eq!(columns(&m, 393.0), 1);
        m.set_view(LiveView::Compact);
        assert_eq!(columns(&m, 393.0), 1);
        assert!(row_h(&m) >= 48.0);
        m.set_view(LiveView::Tree);
        assert_eq!(columns(&m, 393.0), 1);
        assert!(row_h(&m) >= 48.0);
        m.px_tree = 16.0;
        assert!(row_h(&m) >= 48.0);
        m.px_compact = 10.0;
        m.view = LiveView::Compact;
        assert!(row_h(&m) >= 48.0);
        m.view = LiveView::Icons;
        m.icon_px = 48.0;
        assert!((m.icon_px + 36.0 - row_h(&m)).abs() < 0.01);
    }

    #[test]
    fn tree_expand_shows_child_only_when_open() {
        let mut model = Model::new();
        model.view = LiveView::Tree;
        let root = sample("file:/a", "Docs", "/a", true, 0, 0, 1);
        let child = sample("file:/a/c", "note", "/a/c", false, 290, 1_700_000_000, 0);
        let kids = |p: &str| {
            if p == "/a" {
                vec![child.clone()]
            } else {
                Vec::new()
            }
        };
        let flat = flatten(&model, &[root.clone()], &[], &kids, (2026, 10, 25));
        assert_eq!(flat.rows.len(), 1);
        assert_eq!(flat.rows[0].depth, 0);
        assert!(!flat.rows[0].expanded);
        assert!(flat.rows.iter().all(|r| r.depth == 0));
        model.toggle_expand("/a");
        let flat = flatten(&model, &[root.clone()], &[], &kids, (2026, 10, 25));
        assert_eq!(flat.rows.len(), 2);
        assert!(flat.rows[0].expanded);
        assert_eq!(flat.rows[1].path, "/a/c");
        assert_eq!(flat.rows[1].depth, 1);
        assert_eq!(flat.rows[1].size_label, "290 Б");
        assert_eq!(flat.rows[0].size_label, "1 объект");
        model.toggle_expand("/a");
        let flat = flatten(&model, &[root], &[], &kids, (2026, 10, 25));
        assert_eq!(flat.rows.len(), 1);
    }

    #[test]
    fn tree_does_not_expand_past_depth_six() {
        let mut model = Model::new();
        let root = sample("file:/a", "a", "/a", true, 0, 0, 1);
        let mut path = "/a".to_string();
        model.expanded.push(path.clone());
        for _ in 0..12 {
            path = format!("{path}/c");
            model.expanded.push(path.clone());
        }
        let kids = |p: &str| {
            let c = format!("{p}/c");
            vec![sample(&c, "c", &c, true, 0, 0, 1)]
        };
        let flat = flatten(&model, &[root], &[], &kids, (2026, 10, 25));
        assert_eq!(flat.rows.len(), 8);
        assert_eq!(flat.rows.iter().map(|r| r.depth).max(), Some(7));
        assert!(flat.rows.last().is_some_and(|r| r.depth == 7 && !r.expanded));
    }

    #[test]
    fn apps_stay_out_of_the_tree() {
        let model = Model::new();
        let file = sample("file:/f", "readme", "/f", false, 2150, 0, 0);
        let mut app = sample("app:phone", "Телефон", "phone", false, 0, 0, 0);
        app.is_app = true;
        let flat = flatten(&model, &[file], &[app], &|_| Vec::new(), (2026, 10, 25));
        assert!(flat.rows.iter().all(|r| r.key != "app:phone"));
        assert_eq!(flat.apps.len(), 1);
        assert!(flat.apps[0].is_app);
        assert_eq!(flat.apps[0].name, "Телефон");
        assert_eq!(flat.rows[0].size_label, "2,1 КиБ");
    }

    #[test]
    fn sort_name_ignores_case_and_type_puts_dirs_first() {
        let mut model = Model::new();
        let nodes = vec![
            sample("f", "b", "/b", false, 5, 20, 0),
            sample("d", "A", "/a", true, 9, 10, 2),
            sample("e", "m", "/m", true, 1, 30, 4),
        ];
        let flat = flatten(&model, &nodes, &[], &|_| Vec::new(), (2026, 10, 25));
        assert_eq!(flat.rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["A", "b", "m"]);
        model.sort = SortKey::Type;
        model.asc = false;
        let flat = flatten(&model, &nodes, &[], &|_| Vec::new(), (2026, 10, 25));
        assert!(flat.rows[0].is_dir && flat.rows[1].is_dir);
        assert!(!flat.rows[2].is_dir);
        assert_eq!(flat.rows[0].name, "m");
        assert_eq!(flat.rows[1].name, "A");
        model.sort = SortKey::Size;
        model.asc = true;
        let flat = flatten(&model, &nodes, &[], &|_| Vec::new(), (2026, 10, 25));
        assert_eq!(flat.rows[0].path, "/m");
        assert_eq!(flat.rows[2].path, "/a");
        model.sort = SortKey::Date;
        model.asc = false;
        let flat = flatten(&model, &nodes, &[], &|_| Vec::new(), (2026, 10, 25));
        assert_eq!(flat.rows[0].path, "/m");
    }

    #[test]
    fn dir_counts_and_status_line() {
        let model = Model::new();
        let nodes = vec![
            sample("1", "a", "/a", true, 0, 0, 1),
            sample("2", "b", "/b", true, 0, 0, 2),
            sample("5", "c", "/c", true, 0, 0, 5),
            sample("11", "d", "/d", true, 0, 0, 11),
            sample("21", "e", "/e", true, 0, 0, 21),
        ];
        let flat = flatten(&model, &nodes, &[], &|_| Vec::new(), (2026, 10, 25));
        let labels: Vec<_> = flat.rows.iter().map(|r| r.size_label.as_str()).collect();
        assert_eq!(labels, vec!["1 объект", "2 объекта", "5 объектов", "11 объектов", "21 объект"]);
        let s = status_of(10, 3, 28_365);
        assert!(s.contains("10 папок"), "{s}");
        assert!(s.contains("3 файла"), "{s}");
        assert!(s.contains("27,7 КиБ"), "{s}");
        assert_eq!(status_of(1, 0, 290), "1 папка, 0 файлов (290 Б)");
    }

    #[test]
    fn state_roundtrip_and_garbage() {
        let mut m = Model::new();
        m.set_view(LiveView::Compact);
        m.rescale(70.0, 393.0);
        m.sort = SortKey::Size;
        m.asc = false;
        m.scroll = 123.0;
        let txt = state_to_text(&m);
        let mut n = Model::new();
        state_from_text(&mut n, &txt);
        assert_eq!(n.view, LiveView::Compact);
        assert_eq!(n.icon_px, 70.0);
        assert_eq!(n.px_icons, 48.0);
        assert_eq!(n.sort, SortKey::Size);
        assert!(!n.asc);
        assert_eq!(n.scroll, 123.0);
        let mut g = Model::new();
        state_from_text(&mut g, "px_icons=nan\npx_tree=9999\nview=zzz\nскролл\nscroll=-5\n");
        assert_eq!(g.px_icons, 48.0);
        assert_eq!(g.px_tree, 256.0);
        assert_eq!(g.view, LiveView::Icons);
        assert_eq!(g.scroll, 0.0);
    }

    #[test]
    fn rescale_changes_columns_smoothly_and_keeps_position() {
        let mut m = Model::new();
        let w = 393.0;
        assert_eq!(columns(&m, w), 4);
        m.rescale(24.0, w);
        assert_eq!(columns(&m, w), 6);
        m.rescale(120.0, w);
        assert_eq!(columns(&m, w), 2);
        m.rescale(48.0, w);
        m.scroll = 84.0 * 10.0; // 10 строк по 4 значка = 40-й значок наверху
        m.rescale(24.0, w); // 6 колонок, строка 60 dp
        let item = m.scroll / row_h(&m) * columns(&m, w) as f32;
        assert!((item - 40.0).abs() < 0.01, "item {item}");
        m.rescale(f32::NAN, w);
        assert!((16.0..=256.0).contains(&m.icon_px));
    }
}
