// Перестановка иконок долгим нажатием: значок вставляется на место под пальцем, остальные сдвигаются.
use super::home_layout::{self as hl, Geom};

/// Сдвиг пальца от места нажатия, после которого это перестановка, а не просто долгое нажатие.
const MOVED: f32 = 12.0;

#[derive(Clone, Debug)]
pub struct Drag {
    pub app: usize,
    /// место значка в плоском порядке на момент нажатия
    pub origin: usize,
    pub x0: f32,
    pub y0: f32,
    pub x: f32,
    pub y: f32,
    pub hover: Option<usize>,
    pub moved: bool,
}

pub fn begin(order: &[usize], app: usize, x: f32, y: f32) -> Option<Drag> {
    let origin = order.iter().position(|&a| a == app)?;
    Some(Drag { app, origin, x0: x, y0: y, x, y, hover: Some(origin), moved: false })
}

pub fn move_to(drag: &mut Drag, g: &Geom, page: usize, len: usize, x: f32, y: f32) {
    drag.x = x;
    drag.y = y;
    if (x - drag.x0).abs() > MOVED || (y - drag.y0).abs() > MOVED {
        drag.moved = true;
    }
    drag.hover = hl::slot_at(g, page, len, x, y);
}

/// Порядок так, как он будет после отпускания: для предпросмотра сдвига.
pub fn preview(order: &[usize], drag: &Drag) -> Vec<usize> {
    let mut v = order.to_vec();
    if let Some(to) = drag.hover {
        hl::move_item(&mut v, drag.origin, to);
    }
    v
}

/// Применяет перестановку; true, если порядок изменился.
pub fn commit(order: &mut Vec<usize>, drag: &Drag) -> bool {
    let before = order.clone();
    if let Some(to) = drag.hover {
        hl::move_item(order, drag.origin, to);
    }
    *order != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_shifts_neighbours() {
        let mut order = vec![10, 11, 12, 13];
        let mut d = begin(&order, 10, 5.0, 5.0).unwrap();
        d.hover = Some(2);
        assert_eq!(preview(&order, &d), vec![11, 12, 10, 13]);
        assert_eq!(order, vec![10, 11, 12, 13], "предпросмотр порядок не меняет");
        assert!(commit(&mut order, &d));
        assert_eq!(order, vec![11, 12, 10, 13]);
    }

    #[test]
    fn drop_outside_grid_changes_nothing() {
        let g = hl::geom(393.0, 816.0);
        let mut order = vec![0, 1, 2];
        let mut d = begin(&order, 1, 100.0, g.grid_top + 5.0).unwrap();
        move_to(&mut d, &g, 0, 3, 100.0, g.dots_y + 10.0);
        assert_eq!(d.hover, None);
        assert!(!commit(&mut order, &d));
        assert_eq!(order, vec![0, 1, 2]);
        assert_eq!(preview(&order, &d), order);
    }

    #[test]
    fn moved_flag_needs_real_travel() {
        let g = hl::geom(393.0, 816.0);
        let mut d = begin(&[0, 1], 0, 50.0, g.grid_top + 10.0).unwrap();
        move_to(&mut d, &g, 0, 2, 53.0, g.grid_top + 12.0);
        assert!(!d.moved && d.hover == Some(0));
        move_to(&mut d, &g, 0, 2, 150.0, g.grid_top + 12.0);
        assert!(d.moved && d.hover == Some(1));
    }

    #[test]
    fn begin_unknown_app_is_none() {
        assert!(begin(&[1, 2], 7, 0.0, 0.0).is_none());
    }
}
