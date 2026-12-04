// Сетка файлов 4×4: те же ячейки, что у значков приложений (home_layout::grid_geom).
use super::desk_types::GRID_PER;
use crate::draw::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub key: String,
    pub name: String,
    pub icon: String,
    pub path: String,
    pub is_dir: bool,
    pub is_app: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HitBox {
    pub key: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Как слоты home_layout::icons: центр значка на +34, подпись на +62.
pub const ICON_D: f32 = 56.0;
pub const ICON_DY: f32 = 34.0;
const LABEL_DY: f32 = 62.0;

pub fn pages_of(order: &[String]) -> Vec<Vec<String>> {
    let mut pages: Vec<Vec<String>> = order.chunks(GRID_PER).map(|c| c.to_vec()).collect();
    if pages.is_empty() {
        pages.push(Vec::new());
    }
    pages
}

// page_dx только для рисунка: попадание по несмещённой сетке этой страницы.
pub fn hit(w: f32, h: f32, page: &[String], page_dx: f32, x: f32, y: f32) -> Option<usize> {
    let _ = page_dx;
    if page.is_empty() || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let g = super::home_layout::grid_geom(w, h);
    if g.cell_w < 1.0 || g.cell_h < 1.0 || g.cols == 0 || g.rows == 0 {
        return None;
    }
    let grid_bot = g.grid_top + g.cell_h * g.rows as f32;
    if x < 0.0 || x >= g.w || y < g.grid_top || y >= grid_bot {
        return None;
    }
    let col = (x / g.cell_w) as usize;
    let row = ((y - g.grid_top) / g.cell_h) as usize;
    if col >= g.cols || row >= g.rows {
        return None;
    }
    let i = row * g.cols + col;
    if i < page.len() { Some(i) } else { None }
}

// Слот — индекс после снятия ключа (0..GRID_PER). Переполнение уходит на следующие страницы.
pub fn move_cell(pages: &mut Vec<Vec<String>>, from_page: usize, from_i: usize, to_page: usize, to_slot: usize) {
    if pages.is_empty() {
        pages.push(Vec::new());
        return;
    }
    if from_page >= pages.len() || from_i >= pages[from_page].len() {
        return;
    }
    let key = pages[from_page].remove(from_i);
    let to_slot = to_slot.min(GRID_PER.saturating_sub(1));
    let to_page = to_page.min(pages.len());
    if to_page == pages.len() {
        pages.push(Vec::new());
    }
    let at = to_slot.min(pages[to_page].len());
    pages[to_page].insert(at, key);
    reflow(pages);
    trim_tail(pages);
}

// Сначала ключи из order, которые есть в cells. Чужие ключи order пропускаются. Остальные cells — в конце.
pub fn cells_ordered(order: &[String], cells: &[Cell]) -> Vec<Cell> {
    let mut used = vec![false; cells.len()];
    let mut out = Vec::with_capacity(cells.len());
    for key in order {
        if let Some((i, c)) = cells.iter().enumerate().find(|(i, c)| !used[*i] && c.key == *key) {
            used[i] = true;
            out.push(c.clone());
        }
    }
    for (i, c) in cells.iter().enumerate() {
        if !used[i] {
            out.push(c.clone());
        }
    }
    out
}

// `cells` — полный порядок, `page` — номер страницы. Соседняя страница рисуется при сдвиге.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    cv: &mut crate::draw::Cv,
    fonts: &mut crate::draw::Fonts,
    icons: &mut crate::icons::IconCache,
    cells: &[Cell],
    page: usize,
    page_dx: f32,
    selected: &[String],
    drop_slot: Option<usize>,
) -> Vec<HitBox> {
    let g = super::home_layout::grid_geom(cv.w(), cv.h());
    let mut hits = Vec::new();
    let n = count_pages(cells.len());
    let cur = page_slice(cells, page);
    paint_page(cv, fonts, icons, cur, page_dx, selected, drop_slot, &g, &mut hits);
    if cur.is_empty() {
        empty_label(cv, fonts, page_dx, &g);
    }
    if page_dx < -1.0 {
        let np = page.saturating_add(1);
        if np < n {
            side_page(cv, fonts, icons, cells, np, page_dx + g.w, selected, &g, &mut hits);
        }
    } else if page_dx > 1.0 && page > 0 && page - 1 < n {
        side_page(cv, fonts, icons, cells, page - 1, page_dx - g.w, selected, &g, &mut hits);
    }
    hits
}

fn count_pages(n: usize) -> usize {
    let n = n.div_ceil(GRID_PER);
    if n == 0 { 1 } else { n }
}

fn page_slice(cells: &[Cell], page: usize) -> &[Cell] {
    let start = page.saturating_mul(GRID_PER);
    if start >= cells.len() {
        &[]
    } else {
        let end = (start + GRID_PER).min(cells.len());
        &cells[start..end]
    }
}

fn reflow(pages: &mut Vec<Vec<String>>) {
    let mut i = 0;
    while i < pages.len() {
        if pages[i].len() > GRID_PER {
            let extra = pages[i].split_off(GRID_PER);
            if i + 1 == pages.len() {
                pages.push(extra);
            } else {
                let mut merged = extra;
                merged.append(&mut pages[i + 1]);
                pages[i + 1] = merged;
            }
        }
        i += 1;
    }
}

// Пустые страницы только с хвоста. Если ключей не осталось — одна пустая.
fn trim_tail(pages: &mut Vec<Vec<String>>) {
    while pages.len() > 1 && pages.last().map(|p| p.is_empty()).unwrap_or(false) {
        pages.pop();
    }
    if pages.is_empty() {
        pages.push(Vec::new());
    }
}

fn cell_rect(shift: f32, index: usize, g: &super::home_layout::Geom) -> (f32, f32, f32, f32) {
    let col = index % g.cols.max(1);
    let row = index / g.cols.max(1);
    let x = shift + g.cell_w * col as f32;
    let y = g.grid_top + g.cell_h * row as f32;
    (x, y, g.cell_w, g.cell_h)
}

fn empty_label(cv: &mut Cv, fonts: &mut Fonts, shift: f32, g: &super::home_layout::Geom) {
    let cx = shift + g.w * 0.5;
    let cy = g.grid_top + g.cell_h * g.rows as f32 * 0.5;
    // Поверх обоев: белый текст с тенью, как часы и подписи стола.
    cv.txt_wall(&mut fonts.reg, cx, cy, 15.0, "Папка пуста", 1.0, 1.0);
}

#[allow(clippy::too_many_arguments)]
fn side_page(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    cells: &[Cell],
    page: usize,
    shift: f32,
    selected: &[String],
    g: &super::home_layout::Geom,
    hits: &mut Vec<HitBox>,
) {
    let slice = page_slice(cells, page);
    paint_page(cv, fonts, icons, slice, shift, selected, None, g, hits);
    if slice.is_empty() {
        empty_label(cv, fonts, shift, g);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_page(
    cv: &mut Cv,
    fonts: &mut Fonts,
    icons: &mut crate::icons::IconCache,
    cells: &[Cell],
    shift: f32,
    selected: &[String],
    drop_slot: Option<usize>,
    g: &super::home_layout::Geom,
    hits: &mut Vec<HitBox>,
) {
    if g.cols == 0 || g.rows == 0 {
        return;
    }
    let cap = g.cols * g.rows;
    if let Some(slot) = drop_slot {
        if slot < cap {
            let (x, y, w, h) = cell_rect(shift, slot, g);
            let inset = 4.0;
            cv.rr(x + inset, y + inset, (w - inset * 2.0).max(0.0), (h - inset * 2.0).max(0.0), 12.0, BZ_ACCENT, 0.45);
        }
    }
    for (s, cell) in cells.iter().enumerate() {
        if s >= cap {
            break;
        }
        let (x, y, w, h) = cell_rect(shift, s, g);
        let cx = x + w * 0.5;
        let cy = y + ICON_DY;
        if selected.iter().any(|k| k == &cell.key) {
            let side = ICON_D + 8.0;
            cv.rr(cx - side * 0.5, cy - side * 0.5, side, side, 12.0, BZ_ON, 1.0);
        }
        if let Some(path) = icons.place(&cell.icon) {
            cv.app_icon_c(&path, cx, cy, ICON_D, 1.0);
        } else {
            cv.circle(cx, cy, ICON_D * 0.5, BZ_ACCENT, 1.0);
            let letter: String = cell.name.chars().next().unwrap_or('?').to_uppercase().collect();
            cv.txt_c(&mut fonts.med, cx, cy, 22.0, &letter, WHITE, 1.0);
        }
        let max_w = (w - 12.0).max(8.0);
        cv.caption(&mut fonts.reg, cx, y + LABEL_DY, max_w, &cell.name, BZ_TEXT, 1.0, true);
        hits.push(HitBox { key: cell.key.clone(), x, y, w, h });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("k{i}")).collect()
    }

    fn cell(key: &str) -> Cell {
        Cell {
            key: key.into(),
            name: format!("{key}.txt"),
            icon: String::new(),
            path: format!("/tmp/{key}.txt"),
            is_dir: false,
            is_app: false,
        }
    }

    fn flat(pages: &[Vec<String>]) -> Vec<String> {
        let mut v: Vec<String> = pages.iter().flatten().cloned().collect();
        v.sort();
        v
    }

    fn sv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn pages_of_zero_one_sixteen_seventeen() {
        assert_eq!(GRID_PER, 16);
        assert_eq!(pages_of(&[]), vec![Vec::<String>::new()]);
        assert_eq!(pages_of(&keys(1)), vec![keys(1)]);
        let p16 = pages_of(&keys(16));
        assert_eq!(p16, vec![keys(16)]);
        let p17 = pages_of(&keys(17));
        assert_eq!(p17.len(), 2);
        assert_eq!(p17[0], keys(16));
        assert_eq!(p17[1], sv(&["k16"]));
    }

    #[test]
    fn move_slot0_to_slot3_same_page() {
        let mut pages = vec![vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into()]];
        move_cell(&mut pages, 0, 0, 0, 3);
        assert_eq!(pages, vec![sv(&["b", "c", "d", "a", "e"])]);
    }

    #[test]
    fn move_overflows_onto_new_page() {
        let full: Vec<String> = (0..GRID_PER).map(|i| format!("a{i}")).collect();
        let mut pages = vec![vec!["y".into(), "z".into()], full];
        let before = flat(&pages);
        move_cell(&mut pages, 0, 0, 1, 0);
        assert_eq!(flat(&pages), before);
        assert!(pages.iter().all(|p| p.len() <= GRID_PER));
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[0], sv(&["z"]));
        assert_eq!(pages[1][0], "y");
        assert_eq!(pages[1].len(), GRID_PER);
        assert_eq!(pages[2], sv(&["a15"]));
    }

    #[test]
    fn trailing_empty_page_dropped() {
        let mut pages = vec![vec!["a".into(), "b".into()], vec!["c".into()]];
        move_cell(&mut pages, 1, 0, 0, 2);
        assert_eq!(pages, vec![sv(&["a", "b", "c"])]);
        let mut pages = vec![vec![]];
        move_cell(&mut pages, 3, 0, 0, 0);
        assert_eq!(pages, vec![Vec::<String>::new()]);
    }

    #[test]
    fn to_slot_clamped_and_bad_index_keeps_keys() {
        let mut pages = vec![vec!["a".into(), "b".into(), "c".into(), "d".into()]];
        move_cell(&mut pages, 0, 0, 0, 100);
        assert_eq!(pages, vec![sv(&["b", "c", "d", "a"])]);
        let snap = pages.clone();
        move_cell(&mut pages, 4, 0, 0, 0);
        move_cell(&mut pages, 0, 9, 0, 1);
        assert_eq!(pages, snap);
    }

    #[test]
    fn cells_ordered_appends_unknown_key() {
        let cells = vec![cell("c"), cell("a"), cell("b")];
        let got = cells_ordered(&["a".into(), "missing".into()], &cells);
        let keys: Vec<_> = got.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["a", "c", "b"]);
        assert_eq!(got[0].name, "a.txt");
        assert_eq!(cells_ordered(&[], &cells).len(), 3);
    }

    #[test]
    fn hit_first_cell_and_miss() {
        let (w, h) = (393.0, 851.0);
        let g = super::super::home_layout::grid_geom(w, h);
        let page = vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into()];
        let x = g.cell_w * 0.5;
        let y = g.grid_top + 4.0;
        assert_eq!(hit(w, h, &page, 120.0, x, y), Some(0));
        assert_eq!(hit(w, h, &page, -w, x, y), Some(0));
        assert_eq!(hit(w, h, &page, 0.0, x, g.grid_top - 1.0), None);
        assert_eq!(hit(w, h, &page, 0.0, -1.0, y), None);
        assert_eq!(hit(w, h, &page, 0.0, w + 2.0, y), None);
        let y_empty = g.grid_top + g.cell_h * 2.0 + 2.0;
        assert_eq!(hit(w, h, &page, 0.0, x, y_empty), None);
        assert_eq!(hit(w, h, &[], 0.0, x, y), None);
    }
}
