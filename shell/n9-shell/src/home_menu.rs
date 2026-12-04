// Меню значка на столе (долгое нажатие без перетаскивания) и карточка «о приложении».
use crate::apps::App;
use crate::draw::*;

const MENU_W: f32 = 264.0;
/// Строка не ниже 48 dp.
pub const ROW_H: f32 = 52.0;
const ROWS: usize = 3;
const MENU_H: f32 = ROW_H * ROWS as f32;

#[derive(Clone, Debug)]
pub struct Menu {
    pub app: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Меню над пальцем (или под ним, если сверху нет места); целиком на экране и над полосой жестов.
pub fn menu_for(app: usize, ax: f32, ay: f32, screen: (f32, f32)) -> Menu {
    let (w, h) = (MENU_W, MENU_H);
    let x = (ax - w / 2.0).clamp(8.0, (screen.0 - w - 8.0).max(8.0));
    let y = (ay - h - 8.0).clamp(super::BAR_H + 8.0, (screen.1 - super::GEST_H - h - 8.0).max(8.0));
    Menu { app, x, y, w, h }
}

pub fn draw(cv: &mut Cv, r: &mut super::Res, apps: &[App], menu: Option<&Menu>, about: Option<usize>, screen: (f32, f32), hits: &mut Vec<super::Hit>) {
    let (w, h) = screen;
    if let Some(m) = menu {
        // Dismiss раньше пунктов: hit_test перебирает хиты с конца.
        hits.push(super::Hit { x: 0.0, y: 0.0, w, h, act: super::Act::Dismiss });
        cv.shadow(m.x, m.y, m.w, m.h, 14.0, 3.0);
        cv.rr(m.x, m.y, m.w, m.h, 14.0, BZ_TILE, 1.0);
        let items = [("Открыть", super::Act::MenuOpen), ("Скрыть со стола", super::Act::MenuHide), ("Сведения о приложении", super::Act::MenuAbout)];
        for (n, (label, act)) in items.into_iter().enumerate() {
            let y = m.y + ROW_H * n as f32;
            if n > 0 {
                cv.rect(m.x + 12.0, y, m.w - 24.0, 1.0, BZ_BORDER, 1.0);
            }
            cv.txt_fit(&mut r.fonts.med, m.x + 16.0, y + ROW_H / 2.0 + 1.0, 14.0, label, m.w - 32.0, BZ_TEXT, 1.0);
            hits.push(super::Hit { x: m.x, y, w: m.w, h: ROW_H, act });
        }
    }
    if let Some(ai) = about {
        if let Some(a) = apps.get(ai) {
            hits.push(super::Hit { x: 0.0, y: 0.0, w, h, act: super::Act::Dismiss });
            draw_about(cv, r, a, screen, hits);
        }
    }
}

fn draw_about(cv: &mut Cv, r: &mut super::Res, a: &App, screen: (f32, f32), hits: &mut Vec<super::Hit>) {
    let (w, h) = screen;
    cv.rect(0.0, 0.0, w, h, BLACK, 0.35);
    let (cw, ch) = ((w - 36.0).min(340.0), 292.0);
    let (x, y) = ((w - cw) / 2.0, (h - ch) / 2.0);
    cv.shadow(x, y + 3.0, cw, ch, 18.0, 4.0);
    cv.rr(x, y, cw, ch, 18.0, BZ_TILE, 1.0);
    super::draw_app_s(cv, r, a, x + cw / 2.0, y + 48.0, 64.0, false, 1.0, 1.0);
    cv.caption(&mut r.fonts.med, x + cw / 2.0, y + 86.0, cw - 28.0, &a.name, BZ_TEXT, 1.0, false);
    let sub = if !a.generic.is_empty() { a.generic.as_str() } else { "Приложение" };
    cv.caption(&mut r.fonts.reg, x + cw / 2.0, y + 124.0, cw - 28.0, sub, BZ_TEXT2, 1.0, false);
    cv.txt_fit(&mut r.fonts.reg, x + 16.0, y + 176.0, 13.0, &format!("Запуск: {}", a.exec), cw - 32.0, BZ_TEXT2, 1.0);
    let cats = if a.categories.is_empty() { "—".to_string() } else { a.categories.join(", ") };
    cv.txt_fit(&mut r.fonts.reg, x + 16.0, y + 198.0, 13.0, &format!("Разделы: {cats}"), cw - 32.0, BZ_TEXT2, 1.0);
    let (bx, by, bw, bh) = (x + 16.0, y + ch - 58.0, cw - 32.0, 48.0);
    cv.rr(bx, by, bw, bh, 12.0, BZ_ACCENT, 1.0);
    cv.txt_c(&mut r.fonts.med, x + cw / 2.0, by + bh / 2.0, 15.0, "Закрыть", WHITE, 1.0);
    hits.push(super::Hit { x: bx, y: by, w: bw, h: bh, act: super::Act::AboutClose });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_stays_on_screen_above_gesture_strip() {
        let screen = (393.0, 816.0);
        for (x, y) in [(5.0, 5.0), (390.0, 800.0), (200.0, 400.0), (0.0, 815.0)] {
            let m = menu_for(0, x, y, screen);
            assert!(m.x >= 8.0 && m.x + m.w <= screen.0 - 8.0 + 0.01, "{x},{y}");
            assert!(m.y >= super::super::BAR_H && m.y + m.h <= screen.1 - super::super::GEST_H + 0.01, "{x},{y}");
        }
    }

    #[test]
    fn rows_are_touch_sized() {
        assert!(ROW_H >= 48.0);
        let m = menu_for(0, 200.0, 400.0, (393.0, 816.0));
        assert_eq!(m.h, ROW_H * 3.0);
    }
}
