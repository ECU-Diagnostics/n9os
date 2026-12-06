// Экран задач (Recents): карточки с живой миниатюрой окна, заголовком и значком.
// Касание = переключиться, смах вверх или крестик = закрыть, «Закрыть все», пусто = подсказка.
// Рисуется только пока открыт (слой уезжает за экран), анимации по времени, миниатюры снимаются при открытии
// (см. thumbs.rs) и забываются при закрытии.
use crate::draw::*;
use std::time::Instant;
use tiny_skia::Pixmap;

pub const CARD_W: f32 = 236.0;
pub const GAP: f32 = 16.0;
const PITCH: f32 = CARD_W + GAP;
const HEAD: f32 = 48.0;
/// Сколько карточек получают миниатюру одновременно (бюджет памяти: ~3 МБ на карточку при 1080 px).
pub const MAX_THUMBS: usize = 8;
/// Появление миниатюры поверх значка, секунды.
pub const FADE_S: f32 = 0.18;
/// Задержка между карточками при «Закрыть все».
pub const STAGGER_S: f32 = 0.04;
const WELL_R: f32 = 10.0;

pub struct Thumb {
    pub pm: Pixmap,
    pub born: Instant,
}

/// Критически затухающая пружина (аналитический шаг, не зависит от dt). Единицы — dp или слоты, как у вызывающего.
#[derive(Clone, Copy, Debug)]
pub struct Sp {
    pub x: f32,
    pub v: f32,
    pub target: f32,
    pub w: f32,
}

impl Sp {
    pub fn new(x: f32, v: f32, target: f32, w: f32) -> Self {
        Sp { x, v, target, w }
    }
    pub fn at_rest(&self) -> bool {
        (self.x - self.target).abs() < 0.05 && self.v.abs() < 2.0
    }
    /// true, пока движется.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.at_rest() || !self.x.is_finite() || !self.v.is_finite() {
            self.x = self.target;
            self.v = 0.0;
            return false;
        }
        if dt <= 0.0 {
            return true;
        }
        let y0 = self.x - self.target;
        let b = self.v + self.w * y0;
        let e = (-self.w * dt).exp();
        let y = (y0 + b * dt) * e;
        self.v = (b - self.w * (y0 + b * dt)) * e;
        self.x = self.target + y;
        true
    }
}

/// Жёсткость пружин соседей и возврата карточки.
const W_SLIDE: f32 = 20.0;
const W_BACK: f32 = 30.0;
/// Время, за которое карточка без начальной скорости улетает за экран, с.
pub const FLY_T: f32 = 0.24;

/// Прозрачность карточки по её смещению вверх (одна функция для пальца и полёта -- без скачка при отпускании).
/// Тень не умеет прозрачность, поэтому карточка не гаснет совсем: уходит за экран ещё заметной.
pub fn fade_for(oy: f32, travel: f32) -> f32 {
    let u = (-oy / travel.max(1.0)).clamp(0.0, 1.0);
    1.0 - 0.4 * u
}

/// Путь улёта: от смещения `oy` вверх на `travel` (dp от верха колоды).
fn fly_accel(oy: f32, v0: f32, travel: f32) -> f32 {
    let d = (oy + travel).max(0.0); // сколько ещё лететь
    let v = (-v0).max(0.0);
    (2.0 * (d - v * FLY_T) / (FLY_T * FLY_T)).max(0.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pose {
    /// Лежит в колоде (пружина y к 0).
    Rest,
    /// Ведётся пальцем.
    Drag,
    /// Улетает: ускорение вверх `a`, ожидание `delay`.
    Fly { a: f32, delay: f32 },
}

/// Состояние одной карточки: позиция по x в dp-слотах (`slot * PITCH`) и смещение по y; у каждой своя скорость.
#[derive(Clone, Debug)]
pub struct CardAnim {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub x: Sp,
    pub y: Sp,
    pose: Pose,
    travel: f32,
}

impl CardAnim {
    pub fn fade(&self) -> f32 {
        fade_for(self.y.x, self.travel)
    }
    pub fn flying(&self) -> bool {
        matches!(self.pose, Pose::Fly { .. })
    }
    fn busy(&self) -> bool {
        match self.pose {
            Pose::Rest => !self.x.at_rest() || !self.y.at_rest(),
            Pose::Drag => false,
            Pose::Fly { .. } => true,
        }
    }
}

/// Анимация всего экрана задач. Каждая карточка помнит свою позицию и скорость, поэтому исчезновение окна из списка
/// `tops` ничего не прыгает: сосед просто получает новую цель и едет к ней одной кривой.
#[derive(Default)]
pub struct Anim {
    pub cards: Vec<CardAnim>,
}

impl Anim {
    pub fn clear(&mut self) {
        self.cards.clear();
    }
    fn find(&mut self, id: u64) -> Option<&mut CardAnim> {
        self.cards.iter_mut().find(|c| c.id == id)
    }
    pub fn get(&self, id: u64) -> Option<&CardAnim> {
        self.cards.iter().find(|c| c.id == id)
    }
    /// Сверить с текущим списком (id, заголовок, app_id) в порядке показа. Новые встают на место без анимации,
    /// пропавшие без улёта (приложение закрылось само) улетают с нулевой скоростью, у остальных меняется цель.
    pub fn sync(&mut self, vis: &[(u64, &str, &str)], travel: f32) {
        for (n, (id, title, app)) in vis.iter().enumerate() {
            let tx = n as f32 * PITCH;
            if let Some(c) = self.find(*id) {
                if c.pose != Pose::Drag {
                    c.x.target = tx;
                }
                if c.title != *title {
                    c.title = title.to_string();
                }
            } else {
                self.cards.push(CardAnim {
                    id: *id,
                    title: title.to_string(),
                    app_id: app.to_string(),
                    x: Sp::new(tx, 0.0, tx, W_SLIDE),
                    y: Sp::new(0.0, 0.0, 0.0, W_BACK),
                    pose: Pose::Rest,
                    travel,
                });
            }
        }
        let gone: Vec<u64> = self
            .cards
            .iter()
            .filter(|c| !c.flying() && !vis.iter().any(|v| v.0 == c.id))
            .map(|c| c.id)
            .collect();
        for id in gone {
            self.fly(id, 0.0, 0.0, 0.0);
        }
    }
    /// Палец ведёт карточку: `oy` -- смещение (вверх < 0).
    pub fn drag(&mut self, id: u64, oy: f32) {
        if let Some(c) = self.find(id) {
            if c.flying() {
                return;
            }
            c.pose = Pose::Drag;
            c.y.x = oy;
            c.y.v = 0.0;
            c.y.target = 0.0;
        }
    }
    /// Отпустили без закрытия: пружина обратно с текущей скоростью пальца (`vy`, dp/с).
    pub fn release_back(&mut self, id: u64, vy: f32) {
        if let Some(c) = self.find(id) {
            if c.pose == Pose::Drag {
                c.pose = Pose::Rest;
                c.y.v = vy;
                c.y.target = 0.0;
            }
        }
    }
    /// Улёт вверх: продолжает движение пальца -- позиция `oy` и скорость `vy` те же, что были в последнем кадре.
    pub fn fly(&mut self, id: u64, oy: f32, vy: f32, delay: f32) {
        if let Some(c) = self.find(id) {
            let v0 = vy.min(0.0);
            let a = fly_accel(oy, v0, c.travel);
            c.y.x = oy;
            c.y.v = v0;
            c.pose = Pose::Fly { a: -a, delay };
        }
    }
    /// Есть ли улетающие, не прошедшие `frac` пути (для плавного выхода домой, когда последняя уже почти ушла).
    pub fn flying_before(&self, frac: f32) -> bool {
        self.cards.iter().any(|c| c.flying() && -c.y.x < c.travel * frac)
    }
    pub fn active(&self) -> bool {
        self.cards.iter().any(|c| c.busy())
    }
    /// Шаг по времени; true, если что-то ещё движется (нужен следующий кадр).
    pub fn step(&mut self, dt: f32) -> bool {
        let mut on = false;
        for c in &mut self.cards {
            match c.pose {
                Pose::Drag => {}
                Pose::Rest => {
                    on |= c.x.step(dt);
                    on |= c.y.step(dt);
                }
                Pose::Fly { a, delay } => {
                    if delay > 0.0 {
                        c.pose = Pose::Fly { a, delay: delay - dt };
                    } else {
                        c.y.x += c.y.v * dt + 0.5 * a * dt * dt;
                        c.y.v += a * dt;
                    }
                    on = true;
                    // соседи в это время едут сами
                    c.x.step(dt);
                }
            }
        }
        let travel_done = |c: &CardAnim| c.flying() && c.y.x <= -c.travel;
        self.cards.retain(|c| !travel_done(c));
        // соседи ещё в пути
        on |= self.cards.iter().any(|c| c.pose == Pose::Rest && !c.x.at_rest());
        on
    }
}

/// Путь улёта: карточка целиком уходит выше экрана.
pub fn travel(screen_h: f32) -> f32 {
    super::BAR_H + 36.0 + card_h(screen_h) + 8.0
}

pub fn card_h(screen_h: f32) -> f32 {
    (screen_h * 0.62).min(520.0)
}

/// Колодец миниатюры, dp.
pub fn well_dp(screen_h: f32) -> (f32, f32) {
    (CARD_W - 24.0, card_h(screen_h) - 64.0)
}

/// Колодец, физические px.
pub fn well_px(scale: f32, screen_h: f32) -> (u32, u32) {
    let (w, h) = well_dp(screen_h);
    ((w * scale).round().max(2.0) as u32, (h * scale).round().max(2.0) as u32)
}

/// Индексы видимых карточек: свежие (больше `seq`) первыми, закрываемые не входят.
pub fn order(tops: &[super::Top]) -> Vec<usize> {
    let mut v: Vec<usize> = tops.iter().enumerate().filter(|(_, t)| !t.hidden).map(|(i, _)| i).collect();
    v.sort_by(|&a, &b| tops[b].seq.cmp(&tops[a].seq).then(a.cmp(&b)));
    v
}

pub fn max_scroll(n_vis: usize) -> f32 {
    ((n_vis as f32 - 1.0).max(0.0)) * PITCH
}

/// Резинка за краями прокрутки.
pub fn rubber(x: f32, mx: f32) -> f32 {
    if x < 0.0 {
        x * 0.35
    } else if x > mx {
        mx + (x - mx) * 0.35
    } else {
        x
    }
}

/// Куда докатить прокрутку: ближайшая карточка с учётом скорости (dp/с, плюс = к более старым).
pub fn snap_target(scroll: f32, v: f32, n: usize) -> f32 {
    if n == 0 {
        return 0.0;
    }
    let idx = ((scroll + v * 0.12) / PITCH).round().clamp(0.0, (n - 1) as f32);
    idx * PITCH
}

pub fn close_enough(dy: f32, vy: f32) -> bool {
    (dy < -90.0 && vy < 300.0) || vy < -900.0
}

/// Смещение карточки за пальцем: вверх 1:1, вниз с сопротивлением.
pub fn drag_offset(d: f32) -> f32 {
    if d < 0.0 { d } else { d * 0.15 }
}

/// Скруглить углы миниатюры (радиус задан в dp при ширине колодца), чтобы не торчали из закруглённой лунки.
pub fn round_corners(pm: &mut Pixmap) {
    let r = WELL_R * pm.width() as f32 / (CARD_W - 24.0);
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let Some(rect) = tiny_skia::Rect::from_xywh(0.0, 0.0, w, h) else { return };
    let mut pb = tiny_skia::PathBuilder::new();
    let k = 0.5522847 * r;
    pb.move_to(rect.left() + r, rect.top());
    pb.line_to(rect.right() - r, rect.top());
    pb.cubic_to(rect.right() - r + k, rect.top(), rect.right(), rect.top() + r - k, rect.right(), rect.top() + r);
    pb.line_to(rect.right(), rect.bottom() - r);
    pb.cubic_to(rect.right(), rect.bottom() - r + k, rect.right() - r + k, rect.bottom(), rect.right() - r, rect.bottom());
    pb.line_to(rect.left() + r, rect.bottom());
    pb.cubic_to(rect.left() + r - k, rect.bottom(), rect.left(), rect.bottom() - r + k, rect.left(), rect.bottom() - r);
    pb.line_to(rect.left(), rect.top() + r);
    pb.cubic_to(rect.left(), rect.top() + r - k, rect.left() + r - k, rect.top(), rect.left() + r, rect.top());
    pb.close();
    let (Some(path), Some(mut mask)) = (pb.finish(), tiny_skia::Mask::new(pm.width(), pm.height())) else { return };
    mask.fill_path(&path, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::identity());
    pm.apply_mask(&mask);
}

struct CardArgs<'a> {
    x: f32,
    y: f32,
    ch: f32,
    a: f32,
    title: &'a str,
    app_id: &'a str,
    id: u64,
    pressed: bool,
    close_btn: bool,
}

fn card(sh: &mut super::Shell, cv: &mut Cv, c: &CardArgs, now: Instant) {
    let (x, y, a, ch) = (c.x, c.y, c.a, c.ch);
    let name = if c.title.is_empty() { c.app_id } else { c.title };
    let (well_w, well_h) = (CARD_W - 24.0, ch - 64.0);
    let app_i = sh.apps.iter().position(|ap| {
        ap.id.eq_ignore_ascii_case(c.app_id)
            || c.app_id.to_lowercase() == ap.exec.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("").to_lowercase()
    });
    cv.shadow(x, y + 4.0, CARD_W, ch, 16.0, 3.0);
    cv.rr(x, y, CARD_W, ch, 16.0, BZ_TILE, a);
    if let Some(ai) = app_i {
        if let Some(ap) = sh.apps.get(ai) {
            super::draw_app_s(cv, &mut sh.r, ap, x + 26.0, y + 24.0, 28.0, false, a, 1.0);
        }
    } else if let Some(ip) = sh.r.icons.path(c.app_id) {
        cv.app_icon_c(&ip, x + 26.0, y + 24.0, 28.0, a);
    }
    let tw = CARD_W - 48.0 - if c.close_btn { 44.0 } else { 16.0 };
    cv.txt_fit(&mut sh.r.fonts.med, x + 48.0, y + 24.0, 14.0, name, tw, BZ_TEXT, a);
    if c.close_btn {
        cv.ico(&mut sh.r.fonts, "close", x + CARD_W - 26.0, y + 24.0, 20.0, BZ_TEXT2, a);
    }
    let (px, py) = (x + 12.0, y + HEAD);
    cv.rr(px, py, well_w, well_h, WELL_R, BZ_BG, a);
    if let Some(th) = sh.thumbs.get(&c.id) {
        // появление поверх значка
        let k = (th.born.elapsed().as_secs_f32() / FADE_S).clamp(0.0, 1.0);
        if k < 1.0 {
            if let Some(ai) = app_i {
                if let Some(ap) = sh.apps.get(ai).cloned() {
                    super::draw_app_s(cv, &mut sh.r, &ap, px + well_w / 2.0, py + well_h / 2.0, 72.0, false, a * 0.95 * (1.0 - k), 1.0);
                }
            }
        }
        if let Some(th) = sh.thumbs.get(&c.id) {
            cv.blit(&th.pm, px, py, a * k);
        }
    } else if let Some(ai) = app_i {
        if let Some(ap) = sh.apps.get(ai).cloned() {
            super::draw_app_s(cv, &mut sh.r, &ap, px + well_w / 2.0, py + well_h / 2.0, 72.0, false, a * 0.95, 1.0);
        }
    }
    if c.pressed {
        cv.rr(x, y, CARD_W, ch, 16.0, BLACK, 0.06 * a);
    }
    let _ = now;
}

/// Колодец пуст — берём последний кадр этого app_id. Смена порядка окон не теряет снимок.
fn pull_id_thumbs(sh: &mut super::Shell, cv: &Cv) {
    let (dw, dh) = well_px(cv.s, cv.h());
    let missing: Vec<(u64, String)> = order(&sh.tops)
        .into_iter()
        .filter_map(|i| {
            let t = &sh.tops[i];
            if t.app_id.is_empty() || sh.thumbs.contains_key(&t.id) { None } else { Some((t.id, t.app_id.clone())) }
        })
        .collect();
    for (id, app) in missing {
        let Some(src) = sh.thumbs_by_id.get(&app) else { continue };
        let Some(mut pm) = super::thumb_cap::fit_cover(src, dw, dh) else { continue };
        round_corners(&mut pm);
        sh.thumbs.insert(id, Thumb { pm, born: Instant::now() });
    }
}

pub fn draw(sh: &mut super::Shell, cv: &mut Cv) {
    pull_id_thumbs(sh, cv);
    let (w, h) = (cv.w(), cv.h());
    let t = sh.recents;
    let now = Instant::now();
    sh.hits_rec.clear();
    cv.rect(0.0, 0.0, w, h, BZ_BG, 0.97 * t);
    let vis = sh.recent_order();
    {
        let list: Vec<(u64, &str, &str)> = vis.iter().map(|&i| (sh.tops[i].id, sh.tops[i].title.as_str(), sh.tops[i].app_id.as_str())).collect();
        sh.ranim.sync(&list, travel(h));
    }
    if vis.is_empty() && sh.ranim.cards.is_empty() && !sh.rclosed_any {
        cv.ico(&mut sh.r.fonts, "view_carousel", w / 2.0, h / 2.0 - 36.0, 56.0, BZ_TEXT2, 0.55 * t);
        cv.txt_c(&mut sh.r.fonts.reg, w / 2.0, h / 2.0 + 14.0, 16.0, "Нет открытых приложений", BZ_TEXT2, t);
        return;
    }
    let ch = card_h(h);
    let cy0 = super::BAR_H + 36.0 + (1.0 - t) * 48.0;
    let scroll = sh.rscroll;
    let cx0 = (w - CARD_W) / 2.0 - scroll;
    // открытые и улетающие: у каждой своя позиция из анимации
    let mut items: Vec<(u64, String, String, f32, f32, f32, bool, Option<usize>)> = Vec::new();
    for ca in &sh.ranim.cards {
        let idx = sh.tops.iter().position(|tp| tp.id == ca.id);
        items.push((ca.id, ca.title.clone(), ca.app_id.clone(), cx0 + ca.x.x, ca.y.x, ca.fade(), ca.flying(), idx));
    }
    items.sort_by(|a, b| (a.6 || a.4 < -0.01).cmp(&(b.6 || b.4 < -0.01)));
    for (id, title, app_id, x, oy, fade, flying, idx) in items {
        if x > w + 8.0 || x + CARD_W < -8.0 {
            continue;
        }
        let y = cy0 + oy;
        let pressed = !flying && matches!((sh.pressed.clone(), idx), (Some(super::Act::Top(k)), Some(i)) if k == i);
        card(sh, cv, &CardArgs { x, y, ch, a: fade * t, title: &title, app_id: &app_id, id, pressed, close_btn: !flying }, now);
        if let (false, Some(i)) = (flying, idx) {
            let hx = x.max(0.0);
            sh.hits_rec.push(super::Hit { x: hx, y: y.max(0.0), w: CARD_W.min(w - hx).max(1.0), h: ch, act: super::Act::Top(i) });
            let bx = x + CARD_W - 48.0;
            if bx >= 0.0 && bx + 48.0 <= w {
                sh.hits_rec.push(super::Hit { x: bx, y: y.max(0.0), w: 48.0, h: HEAD, act: super::Act::CloseCard(i) });
            }
        }
    }
    if !vis.is_empty() {
        let btn_h = 48.0;
        let by = (cy0 + ch + 28.0).min(h - super::GEST_H - btn_h - 12.0);
        cv.rr(w / 2.0 - 78.0, by, 156.0, btn_h, 22.0, BZ_ACCENT, t);
        cv.txt_c(&mut sh.r.fonts.med, w / 2.0, by + btn_h / 2.0, 15.0, "Закрыть все", WHITE, t);
        sh.hits_rec.push(super::Hit { x: w / 2.0 - 78.0, y: by, w: 156.0, h: btn_h, act: super::Act::ClearTops });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use crate::ui::Top;

    fn top(id: u64, seq: u64, hidden: bool) -> Top {
        Top { id, seq, hidden, ..Default::default() }
    }

    /// M6: команды композитору уходят строго по порядку, даже если вызов
    /// медленный; отказ вызывает on_fail с той же командой.
    #[test]
    fn comp_worker_keeps_order_and_reports_failures() {
        use std::sync::{mpsc, Arc, Mutex};
        let log = Arc::new(Mutex::new(Vec::new()));
        let (fail_tx, fail_rx) = mpsc::channel();
        let call_log = log.clone();
        let tx = comp_worker_with(
            move |cmd| {
                // Первый вызов дольше следующих: при потоке на вызов он бы обогнался.
                if cmd == CompCmd::Show(true) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                call_log.lock().unwrap().push(cmd);
                cmd != CompCmd::Toggle
            },
            move |cmd| {
                let _ = fail_tx.send(cmd);
            },
        );
        for cmd in [CompCmd::Show(true), CompCmd::Show(false), CompCmd::Toggle] {
            tx.send(cmd).unwrap();
        }
        assert_eq!(fail_rx.recv_timeout(Duration::from_secs(2)), Ok(CompCmd::Toggle));
        assert_eq!(*log.lock().unwrap(), [CompCmd::Show(true), CompCmd::Show(false), CompCmd::Toggle]);
    }

    #[test]
    fn scroll_and_fling_threshold() {
        assert_eq!(max_scroll(0), 0.0);
        assert_eq!(max_scroll(1), 0.0);
        assert!((max_scroll(3) - 2.0 * PITCH).abs() < 0.1);
        assert!(close_enough(-100.0, 0.0));
        assert!(close_enough(-10.0, -1000.0));
        assert!(!close_enough(-20.0, -100.0));
    }

    #[test]
    fn order_is_recent_first_and_skips_hidden() {
        let tops = vec![top(1, 5, false), top(2, 9, false), top(3, 7, true), top(4, 1, false)];
        assert_eq!(order(&tops), vec![1, 0, 3]);
    }

    #[test]
    fn order_ties_keep_list_order() {
        let tops = vec![top(1, 0, false), top(2, 0, false)];
        assert_eq!(order(&tops), vec![0, 1]);
    }

    #[test]
    fn snap_goes_to_nearest_and_respects_fling() {
        assert_eq!(snap_target(10.0, 0.0, 3), 0.0);
        assert_eq!(snap_target(PITCH * 0.6, 0.0, 3), PITCH);
        // небольшой сдвиг, но быстрый бросок к старым
        assert_eq!(snap_target(PITCH * 0.2, 900.0, 3), PITCH);
        // не дальше последней
        assert_eq!(snap_target(PITCH * 5.0, 0.0, 3), 2.0 * PITCH);
        assert_eq!(snap_target(-50.0, -500.0, 3), 0.0);
        assert_eq!(snap_target(100.0, 0.0, 0), 0.0);
    }

    #[test]
    fn rubber_band_damps_overscroll() {
        assert_eq!(rubber(50.0, 100.0), 50.0);
        assert!((rubber(-100.0, 100.0) + 35.0).abs() < 0.01);
        assert!((rubber(200.0, 100.0) - 135.0).abs() < 0.01);
    }

    fn deck(n: usize) -> Anim {
        let mut a = Anim::default();
        let names: Vec<String> = (0..n).map(|k| format!("w{k}")).collect();
        let list: Vec<(u64, &str, &str)> = names.iter().enumerate().map(|(k, s)| (k as u64 + 1, s.as_str(), "app")).collect();
        a.sync(&list, 560.0);
        a
    }

    fn sync_ids(a: &mut Anim, ids: &[u64]) {
        let list: Vec<(u64, &str, &str)> = ids.iter().map(|&k| (k, "t", "app")).collect();
        a.sync(&list, 560.0);
    }

    #[test]
    fn release_continues_finger_motion() {
        // палец тянул вверх со скоростью -1500 dp/с; в первом кадре после отпускания позиция и скорость те же
        let mut a = deck(3);
        a.drag(2, -120.0);
        a.fly(2, -120.0, -1500.0, 0.0);
        let c = a.get(2).unwrap();
        assert_eq!(c.y.x, -120.0);
        assert_eq!(c.y.v, -1500.0);
        assert!((c.fade() - fade_for(-120.0, 560.0)).abs() < 1e-6, "прозрачность не прыгает");
        a.step(1.0 / 60.0);
        let c = a.get(2).unwrap();
        // шаг не меньше пути на скорости пальца и скорость не упала
        assert!(c.y.x <= -120.0 - 1500.0 / 60.0 + 0.01, "{}", c.y.x);
        assert!(c.y.v <= -1500.0 + 1e-3);
    }

    #[test]
    fn fly_is_monotonic_and_leaves_in_time() {
        for v0 in [0.0, -300.0, -1500.0, -4000.0] {
            let mut a = deck(3);
            a.fly(2, -40.0, v0, 0.0);
            let mut prev = a.get(2).unwrap().y.x;
            let mut frames = 0;
            while a.get(2).is_some() {
                a.step(1.0 / 60.0);
                if let Some(c) = a.get(2) {
                    assert!(c.y.x < prev, "монотонно вверх v0={v0}");
                    prev = c.y.x;
                }
                frames += 1;
                assert!(frames < 30, "улетает не дольше ~0.5 с, v0={v0}");
            }
        }
    }

    #[test]
    fn neighbours_slide_smoothly_without_jump_when_window_leaves_list() {
        let mut a = deck(4);
        a.fly(2, -100.0, -800.0, 0.0);
        // окно сразу исчезло из списка: карточки 3 и 4 получают новые цели, позиции не прыгают
        let before: Vec<f32> = [3u64, 4].iter().map(|&k| a.get(k).unwrap().x.x).collect();
        sync_ids(&mut a, &[1, 3, 4]);
        let after: Vec<f32> = [3u64, 4].iter().map(|&k| a.get(k).unwrap().x.x).collect();
        assert_eq!(before, after, "в момент исчезновения окна никто не прыгает");
        let mut prev = after.clone();
        let mut guard = 0;
        loop {
            let on = a.step(1.0 / 60.0);
            let cur: Vec<f32> = [3u64, 4].iter().map(|&k| a.get(k).unwrap().x.x).collect();
            for (p, c) in prev.iter().zip(&cur) {
                assert!(c <= p, "сдвиг только влево, монотонно");
            }
            prev = cur;
            guard += 1;
            if !on {
                break;
            }
            assert!(guard < 120);
        }
        assert!((prev[0] - PITCH).abs() < 0.1 && (prev[1] - 2.0 * PITCH).abs() < 0.1);
        assert!(a.get(2).is_none(), "улетевшая убрана");
        assert!(!a.active());
    }

    #[test]
    fn neighbour_velocity_is_continuous() {
        let mut a = deck(3);
        a.fly(1, 0.0, 0.0, 0.0);
        sync_ids(&mut a, &[2, 3]);
        a.step(1.0 / 60.0);
        let mut pv = a.get(2).unwrap().x.v;
        for _ in 0..30 {
            a.step(1.0 / 60.0);
            let v = a.get(2).unwrap().x.v;
            assert!((v - pv).abs() < 700.0, "скорость без разрыва: {pv} -> {v}");
            pv = v;
        }
    }

    #[test]
    fn release_back_springs_home_with_finger_velocity() {
        let mut a = deck(2);
        a.drag(1, -50.0);
        a.release_back(1, 200.0);
        assert_eq!(a.get(1).unwrap().y.x, -50.0);
        assert_eq!(a.get(1).unwrap().y.v, 200.0);
        for _ in 0..60 {
            a.step(1.0 / 60.0);
        }
        assert_eq!(a.get(1).unwrap().y.x, 0.0);
        assert!(!a.active());
    }

    #[test]
    fn staggered_fly_waits_then_goes() {
        let mut a = deck(2);
        a.fly(1, 0.0, 0.0, 0.1);
        for _ in 0..5 {
            a.step(1.0 / 60.0);
        }
        assert_eq!(a.get(1).unwrap().y.x, 0.0);
        for _ in 0..12 {
            a.step(1.0 / 60.0);
        }
        assert!(a.get(1).unwrap().y.x < 0.0);
    }

    #[test]
    fn vanished_window_flies_away_instead_of_popping() {
        let mut a = deck(3);
        sync_ids(&mut a, &[1, 3]);
        assert!(a.get(2).unwrap().flying());
    }

    #[test]
    fn idle_deck_is_not_active() {
        let mut a = deck(3);
        assert!(!a.active());
        assert!(!a.step(1.0 / 60.0));
    }

    #[test]
    fn close_threshold_and_drag_offset() {
        assert!(!close_enough(-100.0, 800.0), "тянули вверх, но резко вернули вниз");
        assert_eq!(drag_offset(-30.0), -30.0);
        assert!(drag_offset(20.0) < 5.0);
    }

    #[test]
    fn rounded_corners_clear_the_corner_pixels() {
        let mut pm = Pixmap::new(212, 300).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        round_corners(&mut pm);
        assert_eq!(pm.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(pm.pixel(211, 299).unwrap().alpha(), 0);
        assert_eq!(pm.pixel(106, 150).unwrap().alpha(), 255);
        assert_eq!(pm.pixel(106, 0).unwrap().alpha(), 255);
    }

    #[test]
    fn well_px_scales() {
        let (w, h) = well_px(2.75, 816.0);
        assert_eq!(w, 583);
        assert_eq!(h, ((card_h(816.0) - 64.0) * 2.75).round() as u32);
    }
}

// ---------------------------------------------------------------- задачи композитора

/// Задачи рисует композитор из живых окон (org.n9.Comp1): один источник правды о позе окна,
/// без миниатюр и без второго слоя поверх. Этот слой остаётся запасным: старый композитор,
/// стенд `N9_VIEW=…` и `N9_COMP_OVERVIEW=0`.
const COMP_DEST: &str = "org.n9.Comp1";
const COMP_PATH: &str = "/org/n9/Comp";
/// После неудачного вызова не пробуем композитор столько секунд (он мог перезапуститься).
const COMP_RETRY_S: u64 = 60;

static COMP_OFF_UNTIL: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

#[cfg(test)]
thread_local! {
    /// Тесты ui: притвориться, что задачи рисует композитор.
    pub static COMP_WANTED_FOR_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn comp_overview_wanted() -> bool {
    #[cfg(test)]
    return COMP_WANTED_FOR_TEST.with(|c| c.get());
    #[cfg(not(test))]
    {
        if std::env::var_os("N9_VIEW").is_some() || std::env::var("N9_COMP_OVERVIEW").as_deref() == Ok("0") {
            return false;
        }
        let off = COMP_OFF_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
        off.is_none_or(|until| Instant::now() >= until)
    }
}

pub fn comp_overview_unavailable() {
    *COMP_OFF_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + std::time::Duration::from_secs(COMP_RETRY_S));
}

/// Команда задачам композитора.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompCmd {
    /// ShowOverview(show).
    Show(bool),
    /// ToggleOverview: открыты ли задачи, знает только композитор.
    Toggle,
    /// ToggleKeyboard: спрятать экранную клавиатуру, повторно — вернуть (кнопка панели).
    ToggleKeyboard,
    /// SetScale: масштаб интерфейса в 120-х долях (330 = 2.75), плитка «Масштаб».
    SetScale(u32),
}

/// Один рабочий поток на команды задачам композитора: вызовы уходят строго в
/// порядке команд, быстрое «открыть, закрыть» не кончится открытыми задачами (M6).
/// `on_fail(cmd)` — композитор не ответил на эту команду.
pub fn comp_worker(on_fail: impl Fn(CompCmd) + Send + 'static) -> std::sync::mpsc::Sender<CompCmd> {
    comp_worker_with(comp_overview, on_fail)
}

fn comp_worker_with(
    call: impl Fn(CompCmd) -> bool + Send + 'static,
    on_fail: impl Fn(CompCmd) + Send + 'static,
) -> std::sync::mpsc::Sender<CompCmd> {
    let (tx, rx) = std::sync::mpsc::channel::<CompCmd>();
    let spawned = std::thread::Builder::new().name("n9-comp-overview".into()).spawn(move || {
        for cmd in rx {
            if !call(cmd) {
                on_fail(cmd);
            }
        }
    });
    if let Err(err) = spawned {
        eprintln!("n9-shell: поток задач композитора: {err}");
    }
    tx
}

/// Ждать ответа композитора не дольше: завис — откат на свой слой.
const COMP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Блокирующий вызов; звать из потока. false — композитор не ответил.
/// Соединение не кэшируется навсегда: после ошибки следующий вызов подключается заново.
pub fn comp_overview(cmd: CompCmd) -> bool {
    static CONN: std::sync::Mutex<Option<zbus::blocking::Connection>> = std::sync::Mutex::new(None);
    let mut slot = CONN.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let built = zbus::blocking::connection::Builder::session().and_then(|b| b.method_timeout(COMP_TIMEOUT).build());
        match built {
            Ok(conn) => *slot = Some(conn),
            Err(err) => {
                eprintln!("n9-shell: сессионная шина: {err}");
                return false;
            }
        }
    }
    let Some(conn) = slot.as_ref() else { return false };
    let res = match cmd {
        CompCmd::Show(show) => conn.call_method(Some(COMP_DEST), COMP_PATH, Some(COMP_DEST), "ShowOverview", &(show,)),
        CompCmd::Toggle => conn.call_method(Some(COMP_DEST), COMP_PATH, Some(COMP_DEST), "ToggleOverview", &()),
        CompCmd::ToggleKeyboard => conn.call_method(Some(COMP_DEST), COMP_PATH, Some(COMP_DEST), "ToggleKeyboard", &()),
        CompCmd::SetScale(q) => conn.call_method(Some(COMP_DEST), COMP_PATH, Some(COMP_DEST), "SetScale", &(q as f64 / 120.0,)),
    };
    match res {
        Ok(_) => true,
        Err(err) => {
            eprintln!("n9-shell: org.n9.Comp1 {cmd:?}: {err}");
            *slot = None;
            false
        }
    }
}
