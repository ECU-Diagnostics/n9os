// Контекстное меню стола: лист на всю ширину, пункты 48 dp, разделитель 12 dp.
// Подключается из ui.rs через #[path]. Shell не используется.
use super::desk_types::{FolderColor, ROW_H};
use crate::draw::{BZ_BORDER, BZ_ON, BZ_TEXT, BZ_TEXT2, BZ_TILE, Cv, Fonts, Rgb};

const PAD_Y: f32 = 8.0;
const SEP_H: f32 = 12.0;
const ICON: f32 = 22.0;
const LABEL: f32 = 16.0;
const SHORTCUT: f32 = 13.0;
const RADIUS: f32 = 12.0;
const DISABLED_A: f32 = 0.38;
const SWATCH: f32 = 32.0;
const OTHER_W: f32 = 96.0;
const SEL_H: f32 = 48.0;
const ACTION_H: f32 = 56.0;

const FOLDER: [(FolderColor, Rgb); 5] = [
    (FolderColor::Red, [0xda, 0x44, 0x53]),
    (FolderColor::Yellow, [0xfd, 0xbc, 0x4b]),
    (FolderColor::Orange, [0xf4, 0x77, 0x50]),
    (FolderColor::Green, [0x2e, 0xcc, 0x71]),
    (FolderColor::Blue, [0x3d, 0xae, 0xe9]),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: &'static str,
    pub label: String,
    pub shortcut: &'static str,
    pub icon: &'static str,
    pub enabled: bool,
    pub sub: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Item(Item),
    Sep,
    Colors,
}

#[derive(Clone, Debug)]
pub struct Menu {
    pub rows: Vec<Row>,
    pub scroll: f32,
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub row_h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Item(&'static str),
    Color(FolderColor),
    ColorOther,
    /// Тап по правой части полосы («Выйти», если длинная подпись не влезла). Лист его не возвращает.
    #[allow(dead_code)]
    CloseSel,
}

/// Геометрия строки: `y` от верха панели до scroll, `h` — высота.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowGeom {
    pub y: f32,
    pub h: f32,
}

struct ColorLay {
    inner_x: f32,
    slot: f32,
    other_x: f32,
    sw: f32,
}

fn menu(rows: Vec<Row>) -> Menu {
    Menu { rows, scroll: 0.0, title: String::new() }
}

fn entry(id: &'static str, label: &str, shortcut: &'static str, icon: &'static str, enabled: bool, sub: bool) -> Row {
    Row::Item(Item { id, label: label.to_string(), shortcut, icon, enabled, sub })
}

fn cmd(id: &'static str, label: &str, shortcut: &'static str, icon: &'static str) -> Row {
    entry(id, label, shortcut, icon, true, false)
}

fn subm(id: &'static str, label: &str, icon: &'static str) -> Row {
    entry(id, label, "", icon, true, true)
}

fn cut() -> Row {
    cmd("cut", "Вырезать", "Ctrl+X", "edit-cut")
}
fn rename() -> Row {
    cmd("rename", "Переименовать…", "F2", "edit-rename")
}
fn trash() -> Row {
    cmd("trash", "Удалить в корзину", "Del", "user-trash")
}
fn copy_path() -> Row {
    cmd("copy-path", "Копировать расположение", "Ctrl+Alt+C", "edit-copy")
}
fn duplicate() -> Row {
    cmd("duplicate", "Создать копию", "Ctrl+D", "edit-copy")
}
fn props() -> Row {
    cmd("props", "Свойства", "Alt+Return", "document-properties")
}
fn invert() -> Row {
    cmd("invert", "Обратить выделение", "Ctrl+Shift+A", "edit-select-all")
}
fn all() -> Row {
    cmd("all", "Выделить все", "Ctrl+A", "edit-select-all")
}
fn create() -> Row {
    subm("create", "Создать", "list-add")
}

pub fn menu_empty(can_paste: bool) -> Menu {
    menu(vec![
        create(),
        entry("paste", "Вставить", "", "edit-paste", can_paste, false),
        all(),
        Row::Sep,
        subm("arrange", "Упорядочить по", "view-sort"),
        cmd("refresh", "Обновить", "", "view-refresh"),
        Row::Sep,
        cmd("terminal", "Открыть в терминале", "", "utilities-terminal"),
        cmd("open-desk", "Открыть папку «Рабочий стол»", "", "user-desktop"),
        cmd("wall", "Обои…", "", "preferences-desktop-wallpaper"),
        cmd("settings", "Настройки стола", "", "configure"),
    ])
}

pub fn menu_file(default_app: &str, can_paste: bool) -> Menu {
    let open = if default_app.is_empty() {
        "Открыть".to_string()
    } else {
        format!("Открыть с помощью {default_app}")
    };
    menu(vec![
        cmd("copy", "Копировать", "Ctrl+C", "edit-copy"),
        cut(),
        entry("paste", "Вставить", "", "edit-paste", can_paste, false),
        rename(),
        trash(),
        Row::Sep,
        entry("open", &open, "", "document-open", true, false),
        subm("openwith", "Открыть с помощью…", "document-open"),
        Row::Sep,
        copy_path(),
        duplicate(),
        Row::Sep,
        cmd("move-new", "Переместить в новую папку…", "", "folder-new"),
        subm("share", "Поделиться", "document-share"),
        Row::Sep,
        props(),
        invert(),
        all(),
    ])
}

pub fn menu_folder(can_paste: bool) -> Menu {
    menu(vec![
        cmd("copy", "Копировать", "Ctrl+C", "edit-copy"),
        cut(),
        rename(),
        trash(),
        Row::Sep,
        cmd("open", "Открыть", "", "document-open"),
        cmd("open-fm", "Открыть в файловом менеджере", "", "system-file-manager"),
        subm("folder-apps", "Открыть папку в приложении", "folder-open"),
        Row::Sep,
        create(),
        Row::Sep,
        copy_path(),
        entry("paste", "Вставить файл", "", "edit-paste", can_paste, false),
        duplicate(),
        Row::Sep,
        cmd("terminal", "Открыть терминал здесь", "Alt+Shift+F4", "utilities-terminal"),
        Row::Sep,
        Row::Colors,
        Row::Sep,
        props(),
        Row::Sep,
        invert(),
        all(),
    ])
}

pub fn menu_app() -> Menu {
    menu(vec![
        cmd("open", "Открыть", "", "document-open"),
        cmd("unpin", "Убрать со стола", "", "list-remove"),
        cmd("about", "Сведения о приложении", "", "help-about"),
    ])
}

pub fn menu_multi(n: usize) -> Menu {
    Menu {
        rows: vec![
            cmd("copy", "Копировать", "Ctrl+C", "edit-copy"),
            cut(),
            trash(),
            cmd("delete", "Удалить", "", "edit-delete"),
            props(),
        ],
        scroll: 0.0,
        title: format!("{n} выбрано"),
    }
}

/// Число пунктов «Открыть с помощью» (id статические: ow0..ow15).
pub const OPENWITH_MAX: usize = 16;
const OW_IDS: [&str; OPENWITH_MAX] = [
    "ow0", "ow1", "ow2", "ow3", "ow4", "ow5", "ow6", "ow7", "ow8", "ow9", "ow10", "ow11", "ow12", "ow13", "ow14", "ow15",
];

/// Подменю «Открыть с помощью…»: приложения по именам и «Другое…» в конце.
pub fn openwith_menu(names: &[String]) -> Menu {
    let mut rows: Vec<Row> = names
        .iter()
        .take(OPENWITH_MAX)
        .enumerate()
        .map(|(i, n)| cmd(OW_IDS[i], n, "", "application-x-executable"))
        .collect();
    rows.push(cmd("openwith-other", "Другое…", "", "document-open"));
    menu(rows)
}

pub fn openwith_index(id: &str) -> Option<usize> {
    OW_IDS.iter().position(|s| *s == id)
}

pub fn submenu(id: &str) -> Option<Menu> {
    let rows = match id {
        "create" => vec![
            cmd("new-dir", "Папку", "", "folder-new"),
            cmd("new-txt", "Текстовый документ", "", "text-plain"),
            cmd("new-file", "Пустой файл", "", "document-new"),
            cmd("new-link", "Ссылку на приложение", "", "insert-link"),
        ],
        "arrange" => vec![
            cmd("sort-name", "По имени", "", ""),
            cmd("sort-type", "По типу", "", ""),
            cmd("sort-date", "По дате", "", ""),
            cmd("sort-size", "По размеру", "", ""),
        ],
        "share" => vec![cmd("copy-path", "Копировать ссылку", "", "edit-copy")],
        "openwith" => vec![cmd("openwith-other", "Другое…", "", "document-open")],
        "folder-apps" => vec![cmd("open-fm", "Файлы", "", "system-file-manager")],
        _ => return None,
    };
    Some(menu(rows))
}

/// Лист под статус-баром. `nrows_visual` — число строк по 48 dp (Colors в аргумент
/// сама не добавляется: это тоже строка 48, её включают в счёт снаружи, если нужна).
pub fn panel(screen_w: f32, screen_h: f32, nrows_visual: usize) -> Panel {
    let row_h = ROW_H;
    let max_h = (screen_h - super::BAR_H - super::GEST_H - 8.0).max(0.0);
    let h = (nrows_visual as f32 * row_h + 16.0).min(max_h);
    Panel { x: 8.0, y: super::BAR_H + 4.0, w: (screen_w - 16.0).max(0.0), h, row_h }
}

/// Высоты: Sep 12, пункт и Colors — `ROW_H`. `y` начинается с поля 8 dp.
pub fn row_geom(menu: &Menu) -> Vec<RowGeom> {
    let mut y = PAD_Y;
    let mut out = Vec::with_capacity(menu.rows.len());
    for row in &menu.rows {
        let h = match row {
            Row::Sep => SEP_H,
            Row::Item(_) | Row::Colors => ROW_H,
        };
        out.push(RowGeom { y, h });
        y += h;
    }
    out
}

fn inside(panel: &Panel, x: f32, y: f32) -> bool {
    x >= panel.x && x < panel.x + panel.w && y >= panel.y && y < panel.y + panel.h
}

/// Индекс строки с учётом разной высоты (`row_geom`) и scroll.
/// `&Menu` нужен, потому что Sep ниже пункта: по одной `panel.row_h` индекс врёт.
pub fn row_index(menu: &Menu, panel: &Panel, scroll: f32, x: f32, y: f32) -> Option<usize> {
    if !inside(panel, x, y) {
        return None;
    }
    let cy = y - panel.y + scroll;
    row_geom(menu).into_iter().position(|g| cy >= g.y && cy < g.y + g.h)
}

fn color_lay(panel: &Panel) -> ColorLay {
    let other_w = OTHER_W.min(panel.w * 0.4).max(48.0);
    let other_x = panel.x + panel.w - other_w;
    let inner_x = panel.x + 12.0;
    let slot = ((other_x - inner_x) / 5.0).max(1.0);
    let sw = SWATCH.min((slot - 6.0).max(12.0));
    ColorLay { inner_x, slot, other_x, sw }
}

fn color_hit(panel: &Panel, x: f32) -> Hit {
    let lay = color_lay(panel);
    if x >= lay.other_x {
        return Hit::ColorOther;
    }
    let t = ((x - lay.inner_x) / lay.slot).floor();
    let i = if t.is_finite() { (t as isize).clamp(0, 4) as usize } else { 0 };
    Hit::Color(FOLDER[i].0)
}

pub fn hit_at(menu: &Menu, panel: &Panel, x: f32, y: f32) -> Option<Hit> {
    let i = row_index(menu, panel, menu.scroll, x, y)?;
    match menu.rows.get(i)? {
        Row::Sep => None,
        Row::Item(it) => Some(Hit::Item(it.id)),
        Row::Colors => Some(color_hit(panel, x)),
    }
}

fn glyph(name: &str) -> &str {
    match name {
        "edit-copy" => "content_copy",
        "edit-cut" => "content_cut",
        "edit-paste" => "content_paste",
        "edit-rename" => "drive_file_rename_outline",
        "edit-delete" => "delete_forever",
        "edit-select-all" => "select_all",
        "user-trash" => "delete",
        "document-open" => "file_open",
        "system-file-manager" | "folder-open" => "folder_open",
        "list-add" => "add",
        "document-new" => "note_add",
        "text-plain" => "text_snippet",
        "insert-link" => "link",
        "folder-new" => "create_new_folder",
        "utilities-terminal" => "terminal",
        "document-properties" | "help-about" => "info",
        "document-share" => "share",
        "view-refresh" => "refresh",
        "view-sort" => "sort",
        "user-desktop" => "desktop_windows",
        "preferences-desktop-wallpaper" => "wallpaper",
        "configure" => "settings",
        "list-remove" => "bookmark_remove",
        "chevron_right" => "chevron_right",
        other => other,
    }
}

fn draw_sep(cv: &mut Cv, panel: &Panel, y: f32, h: f32) {
    let cy = y + h * 0.5;
    cv.rect(panel.x + 16.0, cy - 0.5, (panel.w - 32.0).max(0.0), 1.0, BZ_BORDER, 1.0);
}

fn draw_item(cv: &mut Cv, fonts: &mut Fonts, panel: &Panel, y: f32, h: f32, it: &Item) {
    let a = if it.enabled { 1.0 } else { DISABLED_A };
    let cy = y + h * 0.5;
    let left = if it.icon.is_empty() {
        16.0
    } else {
        cv.ico(fonts, glyph(it.icon), panel.x + 16.0 + ICON * 0.5, cy, ICON, BZ_TEXT, a);
        16.0 + ICON + 12.0
    };
    let sc_w = if it.sub {
        24.0
    } else if it.shortcut.is_empty() {
        0.0
    } else {
        cv.txt_w(&mut fonts.reg, SHORTCUT, it.shortcut)
    };
    let maxw = (panel.w - left - 12.0 - sc_w - 16.0).max(24.0);
    cv.txt_fit(&mut fonts.med, panel.x + left, cy, LABEL, &it.label, maxw, BZ_TEXT, a);
    if it.sub {
        cv.ico(fonts, glyph("chevron_right"), panel.x + panel.w - 28.0, cy, 22.0, BZ_TEXT2, a);
    } else if !it.shortcut.is_empty() {
        cv.txt_r(&mut fonts.reg, panel.x + panel.w - 16.0, cy, SHORTCUT, it.shortcut, BZ_TEXT2, a);
    }
}

fn draw_colors(cv: &mut Cv, fonts: &mut Fonts, panel: &Panel, y: f32, h: f32) {
    let lay = color_lay(panel);
    let cy = y + h * 0.5;
    for (i, (_, rgb)) in FOLDER.iter().enumerate() {
        let cx = lay.inner_x + lay.slot * (i as f32 + 0.5);
        cv.rr(cx - lay.sw * 0.5, cy - lay.sw * 0.5, lay.sw, lay.sw, 8.0, *rgb, 1.0);
    }
    let cx = (lay.other_x + panel.x + panel.w) * 0.5;
    let maxw = (panel.x + panel.w - lay.other_x - 8.0).max(24.0);
    cv.txt_fit_c(&mut fonts.med, cx, cy, 15.0, "Другое", maxw, BZ_TEXT, 1.0);
}

/// Лист меню. `show_sel_bar` не рисуется здесь — полоса отдельно, `draw_sel_bar`.
#[allow(dead_code)]
pub fn draw(cv: &mut Cv, fonts: &mut Fonts, menu: &Menu, panel: &Panel, show_sel_bar: bool) {
    let _ = show_sel_bar;
    cv.shadow(panel.x, panel.y + 2.0, panel.w, panel.h, RADIUS, 3.0);
    cv.rr(panel.x, panel.y, panel.w, panel.h, RADIUS, BZ_TILE, 1.0);
    let geom = row_geom(menu);
    cv.set_clip(Some([panel.x, panel.y, panel.w, panel.h]));
    for (row, g) in menu.rows.iter().zip(geom.iter()) {
        let y = panel.y + g.y - menu.scroll;
        if y + g.h < panel.y || y > panel.y + panel.h {
            continue;
        }
        match row {
            Row::Sep => draw_sep(cv, panel, y, g.h),
            Row::Item(it) => draw_item(cv, fonts, panel, y, g.h, it),
            Row::Colors => draw_colors(cv, fonts, panel, y, g.h),
        }
    }
    cv.set_clip(None);
}

/// Полоса режима выделения сразу под статус-баром. Это не меню.
#[allow(dead_code)]
pub fn draw_sel_bar(cv: &mut Cv, fonts: &mut Fonts, n: usize) {
    let w = cv.w();
    let y = super::BAR_H;
    cv.rect(0.0, y, w, SEL_H, BZ_ON, 1.0);
    let cy = y + SEL_H * 0.5;
    let left = format!("Режим выделения · {n}");
    let lw = cv.txt_w(&mut fonts.med, 15.0, &left);
    cv.txt(&mut fonts.med, 16.0, cy, 15.0, &left, BZ_TEXT, 1.0);
    let full = "Выйти из режима выделения";
    let avail = (w - 32.0 - lw - 12.0).max(24.0);
    let right = if cv.txt_w(&mut fonts.med, 14.0, full) <= avail { full } else { "Выйти" };
    cv.txt_r(&mut fonts.med, w - 16.0, cy, 14.0, right, BZ_TEXT, 1.0);
}

/// Нижняя панель действий над полосой жестов.
#[allow(dead_code)]
pub fn draw_action_bar(cv: &mut Cv, fonts: &mut Fonts) {
    let w = cv.w();
    let y = cv.h() - super::GEST_H - ACTION_H;
    cv.rect(0.0, y, w, ACTION_H, BZ_ON, 1.0);
    let cy = y + ACTION_H * 0.5;
    cv.txt_c(&mut fonts.med, w * 0.25, cy, 16.0, "Копировать", BZ_TEXT, 1.0);
    cv.txt_c(&mut fonts.med, w * 0.75, cy, 16.0, "Дополнительно", BZ_TEXT, 1.0);
}

#[cfg(test)]
mod tests {
    use super::super::desk_types::FolderColor;
    use super::*;

    fn ids(m: &Menu) -> Vec<&'static str> {
        m.rows.iter().filter_map(|r| match r {
            Row::Item(it) => Some(it.id),
            _ => None,
        }).collect()
    }

    fn item<'a>(m: &'a Menu, id: &str) -> &'a Item {
        m.rows.iter().find_map(|r| match r {
            Row::Item(it) if it.id == id => Some(it),
            _ => None,
        }).unwrap_or_else(|| panic!("нет {id}"))
    }

    fn assert_ids(m: &Menu, expect: &[&str]) {
        assert_eq!(ids(m).as_slice(), expect);
    }

    #[test]
    fn folder_ids_without_rooms_or_tags() {
        let m = menu_folder(true);
        assert_ids(
            &m,
            &[
                "copy", "cut", "rename", "trash", "open", "open-fm", "folder-apps", "create",
                "copy-path", "paste", "duplicate", "terminal", "props", "invert", "all",
            ],
        );
        let blob = format!("{m:?}");
        assert!(!blob.contains("Комнаты"));
        assert!(!blob.contains("Метки"));
        for id in ["trash", "create", "terminal", "props", "all"] {
            assert!(ids(&m).contains(&id));
        }
    }

    #[test]
    fn paste_enabled_follows_flag() {
        assert!(!item(&menu_folder(false), "paste").enabled);
        assert!(item(&menu_folder(true), "paste").enabled);
        assert!(!item(&menu_empty(false), "paste").enabled);
        assert!(item(&menu_empty(true), "paste").enabled);
        assert_eq!(item(&menu_folder(true), "paste").label, "Вставить файл");
        assert_eq!(item(&menu_empty(true), "paste").label, "Вставить");
    }

    #[test]
    fn file_open_label_and_multi_title() {
        assert_eq!(item(&menu_file("", false), "open").label, "Открыть");
        assert_eq!(item(&menu_file("Галерея", true), "open").label, "Открыть с помощью Галерея");
        assert!(item(&menu_file("Галерея", true), "openwith").sub);
        assert!(item(&menu_file("", true), "paste").enabled);
        assert!(!item(&menu_file("", false), "paste").enabled);
        assert_ids(
            &menu_file("", false),
            &["copy", "cut", "paste", "rename", "trash", "open", "openwith", "copy-path", "duplicate", "move-new", "share", "props", "invert", "all"],
        );
    }

    #[test]
    fn openwith_menu_lists_apps_then_other() {
        let names: Vec<String> = (0..20).map(|i| format!("A{i}")).collect();
        let m = openwith_menu(&names);
        assert_eq!(ids(&m).len(), OPENWITH_MAX + 1);
        assert_eq!(ids(&m)[0], "ow0");
        assert_eq!(*ids(&m).last().unwrap(), "openwith-other");
        assert_eq!(openwith_index("ow3"), Some(3));
        assert_eq!(openwith_index("open"), None);
        assert_ids(&openwith_menu(&[]), &["openwith-other"]);
        assert_eq!(menu_multi(3).title, "3 выбрано");
        assert_ids(&menu_multi(2), &["copy", "cut", "trash", "delete", "props"]);
        assert_ids(&menu_app(), &["open", "unpin", "about"]);
        assert_ids(
            &menu_empty(true),
            &["create", "paste", "all", "arrange", "refresh", "terminal", "open-desk", "wall", "settings"],
        );
    }

    #[test]
    fn panel_is_full_width_row_48() {
        let p = panel(393.0, 851.0, 3);
        assert_eq!(p.row_h, 48.0);
        assert_eq!(p.w, 393.0 - 16.0);
        assert_eq!(p.x, 8.0);
        assert_eq!(p.y, super::super::BAR_H + 4.0);
        assert_eq!(p.h, 3.0 * 48.0 + 16.0);
        let tall = panel(393.0, 851.0, 100);
        assert_eq!(tall.h, 851.0 - super::super::BAR_H - super::super::GEST_H - 8.0);
    }

    #[test]
    fn app_first_row_and_outside() {
        let m = menu_app();
        let p = panel(393.0, 851.0, m.rows.len());
        let y = p.y + p.row_h * 0.5;
        assert_eq!(hit_at(&m, &p, p.x + 24.0, y), Some(Hit::Item("open")));
        assert_eq!(row_index(&m, &p, 0.0, p.x + 24.0, y), Some(0));
        assert!(hit_at(&m, &p, p.x + 24.0, p.y + p.h + 1.0).is_none());
        assert!(hit_at(&m, &p, p.x - 1.0, y).is_none());
    }

    #[test]
    fn submenu_create_and_unknown() {
        let s = submenu("create").expect("create");
        assert!(ids(&s).contains(&"new-dir"));
        assert_ids(&s, &["new-dir", "new-txt", "new-file", "new-link"]);
        assert!(submenu("nope").is_none());
        assert_ids(&submenu("arrange").unwrap(), &["sort-name", "sort-type", "sort-date", "sort-size"]);
        assert_ids(&submenu("share").unwrap(), &["copy-path"]);
        assert_ids(&submenu("openwith").unwrap(), &["openwith-other"]);
        assert_ids(&submenu("folder-apps").unwrap(), &["open-fm"]);
    }

    #[test]
    fn sep_is_12_item_and_colors_are_48() {
        let m = menu_folder(false);
        let g = row_geom(&m);
        assert_eq!(g.len(), m.rows.len());
        let mut y = super::PAD_Y;
        let mut saw_sep = false;
        for (row, geom) in m.rows.iter().zip(g.iter()) {
            let h = match row {
                Row::Sep => {
                    saw_sep = true;
                    12.0
                }
                Row::Item(_) | Row::Colors => 48.0,
            };
            assert_eq!(geom.h, h);
            assert_eq!(geom.y, y);
            y += h;
        }
        assert!(saw_sep);
    }

    #[test]
    fn sep_misses_and_next_item_hits() {
        let m = menu_empty(true);
        let p = panel(393.0, 851.0, 12);
        let g = row_geom(&m);
        let si = m.rows.iter().position(|r| matches!(r, Row::Sep)).unwrap();
        let y = p.y + g[si].y + g[si].h * 0.5;
        assert_eq!(g[si].h, 12.0);
        assert!(hit_at(&m, &p, p.x + 40.0, y).is_none());
        assert_eq!(row_index(&m, &p, 0.0, p.x + 40.0, y), Some(si));
        let ai = m.rows.iter().position(|r| matches!(r, Row::Item(it) if it.id == "arrange")).unwrap();
        let y = p.y + g[ai].y + 10.0;
        assert_eq!(hit_at(&m, &p, p.x + 40.0, y), Some(Hit::Item("arrange")));
    }

    #[test]
    fn folder_color_zones() {
        let m = menu_folder(true);
        let p = panel(393.0, 851.0, 40);
        let g = row_geom(&m);
        let i = m.rows.iter().position(|r| matches!(r, Row::Colors)).unwrap();
        assert_eq!(g[i].h, 48.0);
        let y = p.y + g[i].y + 20.0;
        assert!(y < p.y + p.h, "строка цвета должна попадать в лист");
        let lay = super::color_lay(&p);
        let expect = [
            FolderColor::Red,
            FolderColor::Yellow,
            FolderColor::Orange,
            FolderColor::Green,
            FolderColor::Blue,
        ];
        for (n, col) in expect.iter().enumerate() {
            let x = lay.inner_x + lay.slot * (n as f32 + 0.5);
            assert_eq!(hit_at(&m, &p, x, y), Some(Hit::Color(*col)));
        }
        let x = (lay.other_x + p.x + p.w) * 0.5;
        assert_eq!(hit_at(&m, &p, x, y), Some(Hit::ColorOther));
    }

    #[test]
    fn scroll_shifts_the_row_under_the_point() {
        let mut m = menu_app();
        let p = panel(393.0, 851.0, 3);
        let y = p.y + row_geom(&m)[0].y + 24.0;
        assert_eq!(hit_at(&m, &p, p.x + 20.0, y), Some(Hit::Item("open")));
        m.scroll = 48.0;
        assert_eq!(hit_at(&m, &p, p.x + 20.0, y), Some(Hit::Item("unpin")));
    }
}
