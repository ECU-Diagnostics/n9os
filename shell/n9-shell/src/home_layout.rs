// Раскладка стола без дока и без ящика: все приложения иконками на страницах.
// Источник истины — плоский порядок `order`; страницы получаются из него по геометрии.
use crate::apps::App;
use std::collections::HashSet;

pub const COLS: usize = 4;
/// Строк в режиме «сетка» (файловый стол): там страница всегда 4x4.
pub const GRID_ROWS: usize = 4;
/// Минимальная высота строки: подпись и значок вместе с отступами, не меньше 48 dp на касание.
const MIN_CELL: f32 = 112.0;
const MAX_CELL: f32 = 120.0;

const PRIO: [&str; 14] = [
    "n9-settings", "org.kde.mobile.plasmasettings", "org.kde.plasma.settings", "org.kde.discover", "org.kde.index", "org.kde.kalk",
    "org.kde.kclock", "org.kde.angelfish", "org.kde.okular", "org.kde.gwenview", "org.kde.haruna", "org.kde.elisa", "org.kde.kweather",
    "org.kde.konsole",
];

pub struct Geom {
    pub w: f32,
    pub cols: usize,
    /// строк на первой странице (под часами)
    pub rows: usize,
    /// строк на остальных страницах
    pub rows1: usize,
    pub cell_w: f32,
    pub cell_h: f32,
    pub grid_top: f32,
    pub grid_top1: f32,
    pub clock_cy: f32,
    pub date_cy: f32,
    pub dots_y: f32,
}

impl Geom {
    pub fn rows_of(&self, page: usize) -> usize {
        if page == 0 { self.rows } else { self.rows1 }
    }
    pub fn top_of(&self, page: usize) -> f32 {
        if page == 0 { self.grid_top } else { self.grid_top1 }
    }
    pub fn cap_of(&self, page: usize) -> usize {
        self.cols * self.rows_of(page)
    }
    /// Номер первого значка страницы в плоском порядке.
    pub fn page_start(&self, page: usize) -> usize {
        if page == 0 { 0 } else { self.cap_of(0) + (page - 1) * self.cap_of(1) }
    }
    pub fn grid_bottom(&self, page: usize) -> f32 {
        self.top_of(page) + self.cell_h * self.rows_of(page) as f32
    }
}

pub struct Slot {
    /// место в плоском порядке
    pub pos: usize,
    pub app: usize,
    pub cx: f32,
    pub cy: f32,
    pub label_top: f32,
    pub hit: [f32; 4],
}

fn base(w: f32, h: f32) -> Geom {
    let clock_cy = super::BAR_H + 52.0;
    let date_cy = clock_cy + 40.0;
    // Точки лежат над полосой жестов, сетка заканчивается над точками.
    let dots_y = h - super::GEST_H - 26.0;
    Geom { w, cols: COLS, rows: GRID_ROWS, rows1: GRID_ROWS, cell_w: w / COLS as f32, cell_h: MIN_CELL, grid_top: date_cy + 28.0, grid_top1: super::BAR_H + 12.0, clock_cy, date_cy, dots_y }
}

/// Стол приложений: строки подбираются по высоте экрана, на первой странице меньше из-за часов.
pub fn geom(w: f32, h: f32) -> Geom {
    let mut g = base(w, h);
    let bottom = g.dots_y - 12.0;
    let a0 = (bottom - g.grid_top).max(MIN_CELL);
    let a1 = (bottom - g.grid_top1).max(MIN_CELL);
    g.rows = ((a0 / MIN_CELL) as usize).max(1);
    g.rows1 = ((a1 / MIN_CELL) as usize).max(1);
    g.cell_h = (a0 / g.rows as f32).min(a1 / g.rows1 as f32).min(MAX_CELL);
    g
}

/// Режимы «сетка»/«живой»: страница 4x4, те же ячейки, что у значков.
pub fn grid_geom(w: f32, h: f32) -> Geom {
    let mut g = base(w, h);
    let avail = (g.dots_y - 12.0 - g.grid_top).max(96.0);
    g.cell_h = (avail / GRID_ROWS as f32).clamp(96.0, MAX_CELL);
    g
}

/// Порядок по умолчанию: сначала PRIO, дальше каталог по алфавиту (его сортирует apps::load).
pub fn default_order(apps: &[App]) -> Vec<usize> {
    let mut v: Vec<usize> = vec![];
    for id in PRIO {
        if let Some(i) = apps.iter().position(|a| a.id == id) {
            if !v.contains(&i) {
                v.push(i);
            }
        }
    }
    for i in 0..apps.len() {
        if !v.contains(&i) {
            v.push(i);
        }
    }
    v
}

/// Сохранённый порядок поверх каталога: исчезнувшие приложения пропадают, новые встают в конец.
pub fn resolve(apps: &[App], saved: &[String], hidden: &[String]) -> Vec<usize> {
    let hid: HashSet<&str> = hidden.iter().map(|s| s.as_str()).collect();
    let mut seen = HashSet::new();
    let mut v = vec![];
    for id in saved {
        if let Some(i) = apps.iter().position(|a| &a.id == id) {
            if !hid.contains(id.as_str()) && seen.insert(i) {
                v.push(i);
            }
        }
    }
    for i in default_order(apps) {
        if !hid.contains(apps[i].id.as_str()) && seen.insert(i) {
            v.push(i);
        }
    }
    v
}

pub fn paginate(order: &[usize], g: &Geom) -> Vec<Vec<usize>> {
    let mut pages: Vec<Vec<usize>> = vec![];
    let mut at = 0;
    while at < order.len() {
        let cap = g.cap_of(pages.len());
        let end = (at + cap).min(order.len());
        pages.push(order[at..end].to_vec());
        at = end;
    }
    if pages.is_empty() {
        pages.push(vec![]);
    }
    pages
}

/// Перенос значка с места `from` на место `to` со сдвигом остальных.
pub fn move_item(order: &mut Vec<usize>, from: usize, to: usize) {
    if from >= order.len() {
        return;
    }
    let to = to.min(order.len() - 1);
    let a = order.remove(from);
    order.insert(to, a);
}

fn push_page(out: &mut Vec<Slot>, pages: &[Vec<usize>], pi: usize, shift: f32, g: &Geom) {
    let Some(pg) = pages.get(pi) else { return };
    let start = g.page_start(pi);
    for (s, &app) in pg.iter().enumerate() {
        let col = s % g.cols;
        let row = s / g.cols;
        if row >= g.rows_of(pi) {
            continue;
        }
        let top = g.top_of(pi) + row as f32 * g.cell_h;
        out.push(Slot {
            pos: start + s,
            app,
            cx: shift + g.cell_w * (col as f32 + 0.5),
            cy: top + 34.0,
            label_top: top + 62.0,
            hit: [shift + g.cell_w * col as f32, top, g.cell_w, g.cell_h],
        });
    }
}

/// Иконки текущей страницы и соседней, если страница сдвинута.
pub fn icons(pages: &[Vec<usize>], page: usize, page_dx: f32, g: &Geom) -> Vec<Slot> {
    let mut v = vec![];
    push_page(&mut v, pages, page, page_dx, g);
    if page_dx < -1.0 {
        push_page(&mut v, pages, page + 1, page_dx + g.w, g);
    } else if page_dx > 1.0 && page > 0 {
        push_page(&mut v, pages, page - 1, page_dx - g.w, g);
    }
    v
}

/// Место в порядке под пальцем на странице `page`. None, если палец вне сетки.
pub fn slot_at(g: &Geom, page: usize, len: usize, x: f32, y: f32) -> Option<usize> {
    if len == 0 || !(0.0..g.w).contains(&x) || y < g.top_of(page) || y >= g.grid_bottom(page) {
        return None;
    }
    let col = ((x / g.cell_w) as usize).min(g.cols - 1);
    let row = ((y - g.top_of(page)) / g.cell_h) as usize;
    Some((g.page_start(page) + row * g.cols + col).min(len - 1))
}

/// Центр точки страницы i и её зона касания (20x48 dp, не уже 20 и не ниже 48).
pub fn dot(g: &Geom, count: usize, i: usize) -> (f32, [f32; 4]) {
    let cx = g.w / 2.0 + (i as f32 - (count as f32 - 1.0) / 2.0) * 20.0;
    (cx, [cx - 10.0, g.dots_y - 24.0, 20.0, 48.0])
}

pub fn encode(apps: &[App], order: &[usize], hidden: &[String]) -> String {
    let ids: Vec<&str> = order.iter().filter_map(|&i| apps.get(i)).map(|a| a.id.as_str()).collect();
    format!("v2\norder={}\nhide={}\n", ids.join(","), hidden.join(","))
}

fn ids(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Читает v2 и переносит файл v1 (док и страницы): сначала док, потом страницы по порядку.
pub fn decode(txt: &str) -> Option<(Vec<String>, Vec<String>)> {
    let head = txt.lines().next().unwrap_or("");
    let (mut order, mut hidden) = (vec![], vec![]);
    if head.starts_with("v2") {
        for line in txt.lines().skip(1) {
            match line.split_once('=') {
                Some(("order", v)) => order = ids(v),
                Some(("hide", v)) => hidden = ids(v),
                _ => {}
            }
        }
        Some((order, hidden))
    } else if head.starts_with("v1") {
        let mut pages: Vec<(usize, Vec<String>)> = vec![];
        for line in txt.lines().skip(1) {
            let Some((k, v)) = line.split_once('=') else { continue };
            if k == "dock" {
                order.extend(ids(v));
            } else if let Ok(n) = k.parse::<usize>() {
                pages.push((n, ids(v)));
            }
        }
        pages.sort_by_key(|p| p.0);
        for (_, p) in pages {
            order.extend(p);
        }
        Some((order, hidden))
    } else {
        None
    }
}

pub fn layout_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("N9_HOME_LAYOUT") {
        return std::path::PathBuf::from(p);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::PathBuf::from(home).join(".config/n9/home-layout.txt")
}

/// Порядок и скрытые из файла; в тестах файла нет.
pub fn restore(apps: &[App]) -> (Vec<usize>, Vec<String>) {
    let saved = if cfg!(test) { None } else { std::fs::read_to_string(layout_path()).ok().and_then(|t| decode(&t)) };
    match saved {
        Some((o, h)) => (resolve(apps, &o, &h), h),
        None => (default_order(apps), vec![]),
    }
}

pub fn persist(apps: &[App], order: &[usize], hidden: &[String]) {
    if cfg!(test) {
        return;
    }
    let p = layout_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, encode(apps, order, hidden));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::parse_desktop;

    fn app(id: &str, name: &str) -> App {
        parse_desktop(&format!("[Desktop Entry]\nType=Application\nName={name}\nExec=/usr/bin/{id}\n"), id).unwrap()
    }

    fn catalog(n: usize) -> Vec<App> {
        (0..n).map(|i| app(&format!("a{i:02}"), &format!("App {i:02}"))).collect()
    }

    #[test]
    fn default_order_prio_then_alphabet() {
        let apps = vec![app("aaa", "Aaa"), app("org.kde.kalk", "Калькулятор"), app("n9-settings", "Настройки"), app("zzz", "Zzz")];
        let o = default_order(&apps);
        assert_eq!(o, vec![2, 1, 0, 3], "PRIO в своём порядке, потом каталог");
    }

    #[test]
    fn geometry_fits_and_targets_are_big() {
        let g = geom(393.0, 816.0);
        assert!(g.rows >= 4 && g.rows1 >= g.rows);
        assert!(g.cell_h >= 96.0 && g.cell_w >= 48.0);
        assert!(g.grid_bottom(0) <= g.dots_y - 12.0 + 0.01);
        assert!(g.grid_bottom(1) <= g.dots_y - 12.0 + 0.01);
        assert!(g.dots_y + 24.0 <= 816.0 - super::super::GEST_H, "точки над полосой жестов");
        let (_, hit) = dot(&g, 3, 1);
        assert!(hit[3] >= 48.0);
        assert!(g.grid_top > g.date_cy, "сетка под часами");
        assert!(g.grid_top1 > super::super::BAR_H, "вторая страница под статус-баром");
    }

    #[test]
    fn grid_geom_keeps_four_rows() {
        let g = grid_geom(393.0, 816.0);
        assert_eq!((g.cols, g.rows, g.rows1), (4, 4, 4));
        assert!(g.grid_top + g.cell_h * 4.0 < g.dots_y);
    }

    #[test]
    fn paginate_first_page_smaller() {
        let g = geom(393.0, 816.0);
        let apps = catalog(60);
        let pages = paginate(&default_order(&apps), &g);
        assert_eq!(pages[0].len(), g.cap_of(0));
        assert_eq!(pages[1].len(), g.cap_of(1));
        assert_eq!(pages.iter().map(|p| p.len()).sum::<usize>(), 60);
        assert_eq!(g.page_start(2), g.cap_of(0) + g.cap_of(1));
        assert_eq!(paginate(&[], &g), vec![Vec::<usize>::new()]);
    }

    #[test]
    fn new_and_removed_apps_have_no_holes() {
        let apps = catalog(5);
        let saved: Vec<String> = ["a03", "a01", "gone", "a00"].iter().map(|s| s.to_string()).collect();
        let o = resolve(&apps, &saved, &[]);
        assert_eq!(o, vec![3, 1, 0, 2, 4], "пропавший снят, новые a02 a04 в конце");
        let o = resolve(&apps, &saved, &["a01".to_string()]);
        assert_eq!(o, vec![3, 0, 2, 4], "скрытое не на столе");
    }

    #[test]
    fn move_item_inserts_and_shifts() {
        let mut o = vec![0, 1, 2, 3, 4];
        move_item(&mut o, 0, 3);
        assert_eq!(o, vec![1, 2, 3, 0, 4]);
        move_item(&mut o, 4, 0);
        assert_eq!(o, vec![4, 1, 2, 3, 0]);
        move_item(&mut o, 1, 99);
        assert_eq!(o, vec![4, 2, 3, 0, 1], "цель сжимается до конца");
        move_item(&mut o, 9, 0);
        assert_eq!(o.len(), 5);
    }

    #[test]
    fn slot_at_maps_cells_across_pages() {
        let g = geom(393.0, 816.0);
        let y = g.grid_top + 5.0;
        assert_eq!(slot_at(&g, 0, 40, 5.0, y), Some(0));
        assert_eq!(slot_at(&g, 0, 40, 390.0, y), Some(3));
        assert_eq!(slot_at(&g, 0, 40, 5.0, y + g.cell_h), Some(4));
        let first1 = g.cap_of(0);
        assert_eq!(slot_at(&g, 1, 60, 5.0, g.grid_top1 + 3.0), Some(first1));
        assert_eq!(slot_at(&g, 0, 3, 390.0, y + g.cell_h * 2.0), Some(2), "за последним значком — в конец");
        assert_eq!(slot_at(&g, 0, 40, 5.0, g.dots_y), None);
        assert_eq!(slot_at(&g, 0, 40, -1.0, y), None);
        assert_eq!(slot_at(&g, 0, 0, 5.0, y), None);
    }

    #[test]
    fn icons_page_has_hits_above_gesture_strip() {
        let g = geom(393.0, 816.0);
        let apps = catalog(60);
        let pages = paginate(&default_order(&apps), &g);
        for p in 0..2 {
            for s in icons(&pages, p, 0.0, &g) {
                assert!(s.hit[1] + s.hit[3] <= 816.0 - super::super::GEST_H);
                assert!(s.hit[2] >= 48.0 && s.hit[3] >= 48.0);
                assert_eq!(pages[p][s.pos - g.page_start(p)], s.app);
            }
        }
        let both = icons(&pages, 0, -100.0, &g);
        assert!(both.iter().any(|s| s.cx > 393.0 - 100.0 + 1.0 && s.pos >= g.cap_of(0)), "виден край второй страницы");
    }

    #[test]
    fn roundtrip_v2_and_migrate_v1() {
        let apps = catalog(4);
        let txt = encode(&apps, &[2, 0, 3], &["a01".to_string()]);
        let (o, h) = decode(&txt).unwrap();
        assert_eq!(o, vec!["a02", "a00", "a03"]);
        assert_eq!(h, vec!["a01"]);
        assert_eq!(resolve(&apps, &o, &h), vec![2, 0, 3]);
        let v1 = "v1\ndock=a03,,a02\n1=a00\n0=a01\n";
        let (o, h) = decode(v1).unwrap();
        assert_eq!(o, vec!["a03", "a02", "a01", "a00"]);
        assert!(h.is_empty());
        assert!(decode("мусор").is_none());
    }
}
