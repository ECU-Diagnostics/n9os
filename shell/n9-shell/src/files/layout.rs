// Геометрия видов: значки (автосетка), компактно (колонки со значком слева), дерево (строки).
// Чистые функции без рисования и ввода — всё проверяется тестами. Координаты — dp в системе содержимого (y от верха списка).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Icons,
    Compact,
    Tree,
}

/// Пороги размеров значка (dp): сетка и растры значков меняются только на них, масштаб между порогами плавный.
pub const ICON_STEPS: [f32; 8] = [32.0, 40.0, 48.0, 56.0, 64.0, 80.0, 96.0, 128.0];
pub const ZOOM_MIN: f32 = 28.0;
pub const ZOOM_MAX: f32 = 140.0;
pub const ZOOM_DEFAULT: f32 = 56.0;
/// Размеры значков в строках (компактно, дерево).
pub const ROW_ICON_STEPS: [f32; 7] = [16.0, 22.0, 24.0, 32.0, 40.0, 48.0, 64.0];

const PAD: f32 = 8.0;
const LABEL_H: f32 = 32.0;

pub fn clamp_zoom(z: f32) -> f32 {
    if z.is_finite() {
        z.clamp(ZOOM_MIN, ZOOM_MAX)
    } else {
        ZOOM_DEFAULT
    }
}

fn nearest(steps: &[f32], v: f32) -> f32 {
    let mut best = steps[0];
    for &s in steps {
        if (s / v.max(1.0)).ln().abs() < (best / v.max(1.0)).ln().abs() {
            best = s;
        }
    }
    best
}

/// Ближайший порог масштаба (логарифмически) — куда «доезжает» щипок.
pub fn snap_zoom(z: f32) -> f32 {
    nearest(&ICON_STEPS, clamp_zoom(z))
}

/// Следующий порог вверх/вниз (клавиши Ctrl+«+»/«−»).
pub fn step_zoom(z: f32, up: bool) -> f32 {
    let cur = snap_zoom(z);
    let i = ICON_STEPS.iter().position(|&s| s == cur).unwrap_or(3);
    let j = if up { (i + 1).min(ICON_STEPS.len() - 1) } else { i.saturating_sub(1) };
    ICON_STEPS[j]
}

/// Высота строки компактного вида и дерева (dp): при масштабе по умолчанию ровно 48.
pub fn row_h(z: f32) -> f32 {
    (clamp_zoom(z) * 6.0 / 7.0).clamp(36.0, 96.0).round()
}

/// Размер рисуемого значка (dp), квантованный по порогам.
pub fn icon_size(mode: Mode, z: f32) -> f32 {
    match mode {
        Mode::Icons => snap_zoom(z),
        _ => {
            let want = row_h(z) - 14.0;
            let mut best = ROW_ICON_STEPS[0];
            for &s in &ROW_ICON_STEPS {
                if s <= want + 0.5 {
                    best = s;
                }
            }
            best
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Geo {
    pub mode: Mode,
    pub w: f32,
    pub cols: usize,
    pub cell_w: f32,
    pub cell_h: f32,
    pub icon: f32,
    pub pad: f32,
    pub content_h: f32,
    pub n: usize,
}

pub fn geo(mode: Mode, w: f32, zoom: f32, n: usize) -> Geo {
    let z = clamp_zoom(zoom);
    let w = w.max(40.0);
    let icon = icon_size(mode, z);
    let (cols, cell_w, cell_h) = match mode {
        Mode::Icons => {
            // Ячейка растёт вместе со значком (плавно), но не уже 72 dp — подписи должны читаться.
            let min_w = (z + 28.0).max(72.0);
            let cols = (((w - 2.0 * PAD) / min_w).floor() as usize).max(1);
            let cell_w = (w - 2.0 * PAD) / cols as f32;
            (cols, cell_w, z + 8.0 + 6.0 + LABEL_H + 8.0)
        }
        Mode::Compact => {
            let min_w = (icon + 112.0).max(150.0);
            let cols = (((w - 2.0 * PAD) / min_w).floor() as usize).max(1);
            ((cols), (w - 2.0 * PAD) / cols as f32, row_h(z))
        }
        Mode::Tree => (1, w, row_h(z)),
    };
    let rows = if n == 0 { 0 } else { (n + cols - 1) / cols };
    let pad = if mode == Mode::Tree { 0.0 } else { PAD };
    let content_h = if n == 0 { 0.0 } else { pad + rows as f32 * cell_h + pad + 16.0 };
    Geo { mode, w, cols, cell_w, cell_h, icon, pad, content_h, n }
}

impl Geo {
    /// Прямоугольник ячейки i: [x, y, w, h].
    pub fn rect(&self, i: usize) -> [f32; 4] {
        let (r, c) = (i / self.cols, i % self.cols);
        let x0 = if self.mode == Mode::Tree { 0.0 } else { self.pad };
        [x0 + c as f32 * self.cell_w, self.pad + r as f32 * self.cell_h, self.cell_w, self.cell_h]
    }

    /// Ячейка под точкой (x, y) содержимого.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let x0 = if self.mode == Mode::Tree { 0.0 } else { self.pad };
        if x < x0 || y < self.pad || self.n == 0 {
            return None;
        }
        let c = ((x - x0) / self.cell_w).floor();
        let r = ((y - self.pad) / self.cell_h).floor();
        if c < 0.0 || c >= self.cols as f32 || r < 0.0 {
            return None;
        }
        let i = r as usize * self.cols + c as usize;
        if i >= self.n {
            return None;
        }
        // В режиме значков «пустые» поля вокруг картинки и подписи не ловят касание: ячейка целиком кликабельна,
        // но с зазором 2 dp между соседями, чтобы рамка выделения не слипалась.
        let rc = self.rect(i);
        let inner = if self.mode == Mode::Icons { 2.0 } else { 0.0 };
        if x < rc[0] + inner || x > rc[0] + rc[2] - inner || y < rc[1] + inner || y > rc[1] + rc[3] - inner {
            return None;
        }
        Some(i)
    }

    /// Видимый диапазон индексов при прокрутке `scroll` и высоте окна `h` (с запасом в строку).
    pub fn visible(&self, scroll: f32, h: f32) -> std::ops::Range<usize> {
        if self.n == 0 {
            return 0..0;
        }
        let first = (((scroll - self.pad) / self.cell_h).floor() as i64 - 1).max(0) as usize;
        let last = (((scroll + h - self.pad) / self.cell_h).ceil() as i64 + 1).max(0) as usize;
        (first * self.cols).min(self.n)..((last + 1) * self.cols).min(self.n)
    }

    /// Ячейки, пересекающие рамку выделения (x0,y0)-(x1,y1) в координатах содержимого.
    pub fn in_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<usize> {
        let (lx, rx) = (x0.min(x1), x0.max(x1));
        let (ty, by) = (y0.min(y1), y0.max(y1));
        let mut out = vec![];
        for i in self.visible(ty, by - ty) {
            let r = self.rect(i);
            // для значков и колонок используем «тело» ячейки, чтобы рамка не цеплялась за пустоту у края
            let (rl, rr, rt, rb) = (r[0] + 2.0, r[0] + r[2] - 2.0, r[1] + 2.0, r[1] + r[3] - 2.0);
            if rl < rx && rr > lx && rt < by && rb > ty {
                out.push(i);
            }
        }
        out
    }

    /// Целевой scroll, чтобы ячейка i была видна целиком.
    pub fn reveal(&self, i: usize, scroll: f32, view_h: f32) -> f32 {
        let r = self.rect(i);
        if r[1] < scroll {
            r[1] - self.pad
        } else if r[1] + r[3] > scroll + view_h {
            r[1] + r[3] - view_h + self.pad
        } else {
            scroll
        }
    }
}

pub fn max_scroll(content_h: f32, view_h: f32) -> f32 {
    (content_h - view_h).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_zoom_gives_48dp_rows_and_4_columns_on_393() {
        assert_eq!(row_h(ZOOM_DEFAULT), 48.0);
        let g = geo(Mode::Icons, 393.0, ZOOM_DEFAULT, 20);
        assert_eq!(g.cols, 4);
        assert!((g.cell_w * 4.0 + 16.0 - 393.0).abs() < 0.01);
        assert_eq!(g.icon, 56.0);
        assert_eq!(geo(Mode::Tree, 393.0, ZOOM_DEFAULT, 5).cell_h, 48.0);
    }

    #[test]
    fn auto_grid_reflows_with_width_and_zoom() {
        let a = geo(Mode::Icons, 393.0, 56.0, 40).cols;
        let wide = geo(Mode::Icons, 1000.0, 56.0, 40).cols;
        assert!(wide > a);
        let small = geo(Mode::Icons, 393.0, 32.0, 40).cols;
        let big = geo(Mode::Icons, 393.0, 128.0, 40).cols;
        assert!(small >= a && a >= big && big >= 1);
        assert_eq!(geo(Mode::Icons, 60.0, 128.0, 3).cols, 1);
    }

    #[test]
    fn zoom_thresholds() {
        assert_eq!(snap_zoom(30.0), 32.0);
        assert_eq!(snap_zoom(58.0), 56.0);
        assert_eq!(snap_zoom(75.0), 80.0);
        assert_eq!(snap_zoom(1000.0), 128.0);
        assert_eq!(snap_zoom(f32::NAN), 56.0);
        assert_eq!(step_zoom(56.0, true), 64.0);
        assert_eq!(step_zoom(56.0, false), 48.0);
        assert_eq!(step_zoom(128.0, true), 128.0);
        assert_eq!(step_zoom(32.0, false), 32.0);
        // значок квантован: между порогами не меняется, сетка меняется плавно
        assert_eq!(icon_size(Mode::Icons, 57.0), icon_size(Mode::Icons, 58.5));
        assert!(geo(Mode::Icons, 393.0, 57.0, 9).cell_h < geo(Mode::Icons, 393.0, 58.5, 9).cell_h);
    }

    #[test]
    fn row_icons_follow_row_height() {
        assert_eq!(icon_size(Mode::Tree, 56.0), 32.0);
        assert_eq!(icon_size(Mode::Compact, 28.0), 22.0);
        assert_eq!(icon_size(Mode::Tree, 140.0), 64.0);
    }

    #[test]
    fn hit_and_visible_and_band() {
        let g = geo(Mode::Icons, 393.0, 56.0, 10);
        let r0 = g.rect(0);
        assert_eq!(g.hit(r0[0] + 30.0, r0[1] + 30.0), Some(0));
        let r5 = g.rect(5);
        assert_eq!(g.hit(r5[0] + r5[2] / 2.0, r5[1] + 20.0), Some(5));
        assert_eq!(g.hit(1.0, 1.0), None);
        assert_eq!(g.hit(100.0, g.content_h + 50.0), None);
        // последняя строка неполная: ячейка за концом списка пуста
        let r9 = g.rect(9);
        assert_eq!(g.hit(r9[0] + r9[2] + 20.0, r9[1] + 20.0), None);
        let all = g.visible(0.0, 5000.0);
        assert_eq!(all, 0..10);
        let v = geo(Mode::Tree, 393.0, 56.0, 100).visible(480.0, 480.0);
        assert!(v.start <= 9 && v.end >= 20 && v.end <= 24, "{v:?}");
        let band = g.in_rect(r0[0] + 10.0, r0[1] + 10.0, r5[0] + 10.0, r5[1] + 10.0);
        assert!(band.contains(&0) && band.contains(&5) && band.contains(&1) && !band.contains(&9));
    }

    #[test]
    fn reveal_scrolls_minimally() {
        let g = geo(Mode::Tree, 393.0, 56.0, 100);
        assert_eq!(g.reveal(2, 0.0, 480.0), 0.0);
        let s = g.reveal(50, 0.0, 480.0);
        assert!(g.rect(50)[1] + 48.0 <= s + 480.0 + 0.01);
        assert!(g.reveal(0, 900.0, 480.0) < 900.0);
    }

    #[test]
    fn empty_has_no_content() {
        let g = geo(Mode::Icons, 393.0, 56.0, 0);
        assert_eq!(g.content_h, 0.0);
        assert_eq!(g.visible(0.0, 100.0), 0..0);
        assert_eq!(max_scroll(10.0, 100.0), 0.0);
    }
}
