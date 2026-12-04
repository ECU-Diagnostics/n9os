// Статус-бар Plasma Mobile.
// Капля Note 9 — вырез по центру: слева время и оператор (как в Plasma Mobile),
// справа индикаторы. Что не влезло правее капли — выкинуть, влево не переносить.
// Оператор живёт в левом полу-ряду: там всегда ~100 dp свободно, справа же он
// последним выпадал из-за выреза.
// Фон — светлый скрим Breeze, чуть прозрачный; на нём тёмные глифы.
use crate::draw::{Cv, Fonts, Rgb};
use crate::status_model::{BarModel, Rat};

/// Половина ширины капли камеры Note 9 по центру сверху, dp.
pub const NOTCH_HALF_DP: f32 = 28.0;

/// Зазор между значками справа, dp: одинаковый для всех.
const GAP: f32 = 4.0;
const CY: f32 = 15.0;
/// Отступ от левого и правого края экрана, dp: углы панели скруглены, у кромки значки срезало.
pub const SIDE_INSET: f32 = 16.0;
const TIME_X: f32 = SIDE_INSET;
const TIME_X_MIN: f32 = 8.0;
const RIGHT_INSET: f32 = SIDE_INSET;

const TIME_W: f32 = 46.0;
const BADGE_W: f32 = 18.0;
const BADGE_H: f32 = 14.0;
/// Меньше половины высоты: плашка — скруглённый прямоугольник, не круг.
const BADGE_R: f32 = 3.0;
const ALARM_W: f32 = 13.0;
const SILENT_W: f32 = 15.0;
const BT_W: f32 = 9.0;
const WIFI_W: f32 = 15.0;
/// Оператор слева: не шире OP_MAX, не уже OP_MIN (иначе скрыт, не обрезан до «М…»).
const OP_MAX: f32 = 96.0;
const OP_MIN: f32 = 36.0;
const OP_GAP: f32 = 6.0;
const RAT_W: f32 = 14.0;
const RAT_SIZE: f32 = 12.0;
const SIG_W: f32 = 13.0;
/// Корпус батареи (без носика) и его высота, dp.
const BAT_BODY_W: f32 = 22.0;
const BAT_BODY_H: f32 = 12.0;
/// Корпус + зазор + носик.
const BAT_W: f32 = BAT_BODY_W + 2.8;
const PCT_W: f32 = 26.0;

const WIFI_DIM: f32 = 0.45;

/// Светлый скрим Breeze `#fcfcfc`, чуть прозрачный.
const SCRIM: Rgb = [0xfc, 0xfc, 0xfc];
const SCRIM_A: f32 = 0.92;
/// Чернила на светлом скриме.
const INK: Rgb = [0x23, 0x26, 0x29];

/// Запретная зона выреза: [w/2 - NOTCH_HALF_DP, w/2 + NOTCH_HALF_DP].
pub fn notch_bounds(w: f32) -> (f32, f32) {
    let mid = w / 2.0;
    (mid - NOTCH_HALF_DP, mid + NOTCH_HALF_DP)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub x: f32, // левый край слота, dp
    pub w: f32,
    pub kind: SlotKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SlotKind {
    Time,
    Badge,
    Alarm,
    Silent,
    Bt,
    Wifi,
    Operator,
    Rat,
    Signal,
    Battery,
    BatteryPct,
}

struct Piece {
    kind: SlotKind,
    w: f32,
}

fn overlaps(x: f32, w: f32, notch: (f32, f32)) -> bool {
    x < notch.1 && x + w > notch.0
}

fn place_time(notch: (f32, f32)) -> Slot {
    let mut x = TIME_X;
    if overlaps(x, TIME_W, notch) {
        x = TIME_X_MIN;
    }
    // x=8 всё ещё в капле — увести целиком левее выреза, время не укорачивать.
    if overlaps(x, TIME_W, notch) {
        x = notch.0 - TIME_W;
    }
    Slot { x, w: TIME_W, kind: SlotKind::Time }
}

/// Справа налево. Сначала обязательные, затем дополнительные, пока влезают.
fn pieces(m: &BarModel) -> Vec<Piece> {
    let mut v = Vec::new();
    if m.battery_pct >= 0 {
        v.push(Piece { kind: SlotKind::BatteryPct, w: PCT_W });
    }
    v.push(Piece { kind: SlotKind::Battery, w: BAT_W });
    v.push(Piece { kind: SlotKind::Signal, w: SIG_W });
    if rat_visible(m.rat) {
        v.push(Piece { kind: SlotKind::Rat, w: RAT_W });
    }
    if m.wifi_on {
        v.push(Piece { kind: SlotKind::Wifi, w: WIFI_W });
    }
    if m.bt {
        v.push(Piece { kind: SlotKind::Bt, w: BT_W });
    }
    if m.alarm {
        v.push(Piece { kind: SlotKind::Alarm, w: ALARM_W });
    }
    if m.silent {
        v.push(Piece { kind: SlotKind::Silent, w: SILENT_W });
    }
    if m.notif_count > 0 {
        v.push(Piece { kind: SlotKind::Badge, w: BADGE_W });
    }
    v
}

/// Оператор после времени, левее капли. None — не помещается (слишком узкий экран).
fn place_operator(m: &BarModel, time: &Slot, notch: (f32, f32)) -> Option<Slot> {
    if m.operator.is_empty() {
        return None;
    }
    let x = time.x + time.w + OP_GAP;
    let avail = notch.0 - OP_GAP - x;
    if avail < OP_MIN {
        return None;
    }
    Some(Slot { x, w: avail.min(OP_MAX), kind: SlotKind::Operator })
}

fn rat_visible(rat: Rat) -> bool {
    !rat.label().is_empty()
}

/// Только правее капли. Первый слот, который не влезает, обрывает хвост:
/// младшие не перескакивают через него и не уезжают влево от выреза.
fn pack_right(items: &[Piece], right: f32, notch_right: f32) -> Vec<Slot> {
    let mut edge = right;
    let mut used = false;
    let mut slots = Vec::new();
    for p in items {
        let x = if used { edge - GAP - p.w } else { edge - p.w };
        if x < notch_right {
            break;
        }
        slots.push(Slot { x, w: p.w, kind: p.kind.clone() });
        edge = x;
        used = true;
    }
    slots
}

/// Раскладка без Canvas. Время слева (x=SIDE_INSET=16, ширину не режем).
/// Справа налево от x=w-SIDE_INSET, и только правее капли: процент, батарея, сигнал,
/// тип сети, Wi-Fi, затем Bluetooth, будильник, без звука, бейдж.
/// Оператор — слева после времени. Капля пустая. Хвост, который не влез, выкинут.
pub fn layout(w: f32, m: &BarModel) -> Vec<Slot> {
    layout_for(w, false, m)
}

/// Капли в верхней кромке нет, когда экран повёрнут: вырез уходит на короткую
/// боковую сторону. Тогда запретная зона нулевой ширины: правая группа и оператор
/// делят ширину без пустой дыры посередине.
pub fn notch_for(w: f32, landscape: bool) -> (f32, f32) {
    if landscape { (w / 2.0, w / 2.0) } else { notch_bounds(w) }
}

/// Раскладка с учётом ориентации экрана (`landscape` — ширина больше высоты).
pub fn layout_for(w: f32, landscape: bool, m: &BarModel) -> Vec<Slot> {
    let notch = notch_for(w, landscape);
    let time = place_time(notch);
    let mut slots = pack_right(&pieces(m), w - RIGHT_INSET, notch.1);
    if let Some(op) = place_operator(m, &time, notch) {
        slots.push(op);
    }
    slots.push(time);
    slots.sort_by(|a, b| a.x.total_cmp(&b.x));
    slots
}

pub(crate) fn badge_label(count: u32) -> String {
    if count > 9 { "9+".to_string() } else { count.to_string() }
}

/// Светлый `color` (сумма каналов > 600) на скриме не читается — чернила `#232629`.
fn glyph_color(color: Rgb) -> Rgb {
    let sum = u16::from(color[0]) + u16::from(color[1]) + u16::from(color[2]);
    if sum > 600 { INK } else { color }
}

/// Толщина штриха значков: у Breeze 16 px — 1 px при 16, на 14–16 dp держим 1.4.
const STROKE: f32 = 1.4;
/// Цвет заливки батареи на низком заряде (Breeze negative `#da4453`).
const BAT_LOW: Rgb = [0xda, 0x44, 0x53];
/// Цвет заливки при зарядке (Breeze positive `#27ae60`).
const BAT_CHG: Rgb = [0x27, 0xae, 0x60];
/// Ниже этого процента без зарядки заливка красная.
const BAT_LOW_PCT: i32 = 15;
/// Невыбранные деления (полоски сигнала, дуги Wi-Fi): тот же цвет, но бледнее.
const OFF_A: f32 = 0.3;

fn draw_badge(cv: &mut Cv, fonts: &mut Fonts, count: u32, s: &Slot, ink: Rgb) {
    let y = CY - BADGE_H * 0.5;
    cv.rr(s.x, y, s.w, BADGE_H, BADGE_R, ink, 1.0);
    cv.txt_c(&mut fonts.med, s.x + s.w * 0.5, CY, 11.0, &badge_label(count), SCRIM, 1.0);
}

/// Сотовая связь: четыре полоски по возрастанию, как в Breeze. Выкл — все бледные и косая черта.
fn draw_signal(cv: &mut Cv, rat: Rat, signal: u8, s: &Slot, ink: Rgb) {
    let (bw, gap) = (2.2, 1.6);
    let total = 4.0 * bw + 3.0 * gap;
    let x0 = s.x + (s.w - total) * 0.5;
    let bottom = CY + 6.0;
    for i in 0..4u8 {
        let h = 4.0 + 2.6 * f32::from(i);
        let lit = rat != Rat::Off && i < signal;
        let a = if lit { 1.0 } else { OFF_A };
        cv.rr(x0 + f32::from(i) * (bw + gap), bottom - h, bw, h, 0.8, ink, a);
    }
    if rat == Rat::Off {
        cv.line(s.x + 1.5, CY - 6.0, s.x + s.w - 1.5, CY + 6.5, STROKE, ink, 1.0);
    }
}

/// Wi-Fi: точка и три дуги веером. bars 0..4: точка, затем по дуге на деление.
fn draw_wifi(cv: &mut Cv, bars: u8, s: &Slot, ink: Rgb, a: f32) {
    let cx = s.x + s.w * 0.5;
    let by = CY + 5.2;
    let lit = |on: bool| if on { a } else { a * OFF_A };
    cv.circle(cx, by, 1.35, ink, lit(bars >= 1));
    for (i, r) in [3.9_f32, 7.4, 10.9].into_iter().enumerate() {
        cv.arc(cx, by, r, STROKE, -0.125, 0.25, ink, lit(bars as usize >= i + 2));
    }
}

fn draw_bluetooth(cv: &mut Cv, s: &Slot, ink: Rgb) {
    let cx = s.x + s.w * 0.5;
    let p = |dx: f32, dy: f32| (cx + dx, CY + dy);
    let pts = [p(-3.4, -3.4), p(3.4, 3.4), p(0.0, 6.4), p(0.0, -6.4), p(3.4, -3.4), p(-3.4, 3.4)];
    for w in pts.windows(2) {
        cv.line(w[0].0, w[0].1, w[1].0, w[1].1, STROKE, ink, 1.0);
    }
}

fn draw_alarm(cv: &mut Cv, s: &Slot, ink: Rgb) {
    let cx = s.x + s.w * 0.5;
    let cy = CY + 0.6;
    cv.arc(cx, cy, 5.1, STROKE, 0.0, 1.0, ink, 1.0);
    cv.line(cx, cy, cx, cy - 3.0, STROKE, ink, 1.0);
    cv.line(cx, cy, cx + 2.2, cy + 1.4, STROKE, ink, 1.0);
    // Звоночки по верхним краям.
    cv.line(cx - 6.4, cy - 4.4, cx - 4.6, cy - 6.2, STROKE, ink, 1.0);
    cv.line(cx + 6.4, cy - 4.4, cx + 4.6, cy - 6.2, STROKE, ink, 1.0);
}

/// Звук выключен: динамик с крестиком.
fn draw_silent(cv: &mut Cv, s: &Slot, ink: Rgb) {
    let x = s.x + 0.5;
    cv.rr(x, CY - 2.2, 2.6, 4.4, 0.6, ink, 1.0);
    let pts = [(x + 2.4, CY - 2.2), (x + 6.2, CY - 5.2), (x + 6.2, CY + 5.2), (x + 2.4, CY + 2.2)];
    for w in pts.windows(2) {
        cv.line(w[0].0, w[0].1, w[1].0, w[1].1, STROKE, ink, 1.0);
    }
    let (cx, h) = (x + 10.2, 2.4);
    cv.line(cx - h, CY - h, cx + h, CY + h, STROKE, ink, 1.0);
    cv.line(cx - h, CY + h, cx + h, CY - h, STROKE, ink, 1.0);
}

/// Горизонтальная батарея Breeze: корпус с контуром, носик справа, заливка по уровню.
fn draw_battery(cv: &mut Cv, m: &BarModel, s: &Slot, ink: Rgb) {
    let (bw, bh) = (BAT_BODY_W, BAT_BODY_H);
    let (x, y) = (s.x, CY - bh * 0.5);
    cv.stroke_rr(x, y, bw, bh, 2.6, 1.3, ink, 0.9);
    // Носик: короткая плашка по центру правой стороны.
    cv.rr4(x + bw + 0.8, CY - 2.2, 2.0, 4.4, [0.0, 1.2, 1.2, 0.0], ink, 0.9);
    let pct = m.battery_pct.clamp(0, 100);
    if m.battery_pct >= 0 {
        let fill = if m.charging {
            BAT_CHG
        } else if pct <= BAT_LOW_PCT {
            BAT_LOW
        } else {
            ink
        };
        let (ix, iy, ih) = (x + 2.3, y + 2.3, bh - 4.6);
        let iw = (bw - 4.6) * pct as f32 / 100.0;
        let iw = if pct > 0 { iw.max(2.0) } else { 2.0 };
        cv.rr(ix, iy, iw, ih, 1.2, fill, 1.0);
    }
    if m.charging {
        // Молния: ореол цвета скрима, поверх тонкая линия чернил.
        let cx = x + bw * 0.5;
        let pts = [(cx + 1.4, CY - 4.0), (cx - 1.8, CY + 0.4), (cx + 1.8, CY - 0.4), (cx - 1.4, CY + 4.0)];
        for (col, th) in [(SCRIM, 3.2), (ink, 1.4)] {
            for q in pts.windows(2) {
                cv.line(q[0].0, q[0].1, q[1].0, q[1].1, th, col, 1.0);
            }
        }
    }
}

/// Высота слоя `n9-bar`. На общем кадре дампа холст выше экрана: скрим только здесь,
/// иначе светлая плашка закрывает обои.
const BAR_H: f32 = 30.0;

/// Бар высотой 30 dp. Сначала светлый скрим на высоту слоя, затем глифы.
/// `color` — запрошенный цвет глифов; светлый заменяется на чернила.
pub fn draw(cv: &mut Cv, fonts: &mut Fonts, m: &BarModel, color: Rgb, landscape: bool) {
    let h = cv.h().min(BAR_H);
    cv.rect(0.0, 0.0, cv.w(), h, SCRIM, SCRIM_A);
    let ink = glyph_color(color);
    for s in layout_for(cv.w(), landscape, m) {
        match &s.kind {
            SlotKind::Time => cv.txt(&mut fonts.med, s.x, CY, 14.0, &m.time, ink, 1.0),
            SlotKind::Badge => draw_badge(cv, fonts, m.notif_count, &s, ink),
            SlotKind::Alarm => draw_alarm(cv, &s, ink),
            SlotKind::Silent => draw_silent(cv, &s, ink),
            SlotKind::Bt => draw_bluetooth(cv, &s, ink),
            SlotKind::Wifi => draw_wifi(cv, m.wifi_bars, &s, ink, if m.wifi_associated { 1.0 } else { WIFI_DIM }),
            SlotKind::Operator => cv.txt_fit(&mut fonts.med, s.x, CY, 12.0, &m.operator, s.w, ink, 1.0),
            SlotKind::Rat => cv.txt_c(&mut fonts.med, s.x + s.w * 0.5, CY, RAT_SIZE, m.rat.label(), ink, 1.0),
            SlotKind::Signal => draw_signal(cv, m.rat, m.signal, &s, ink),
            SlotKind::Battery => draw_battery(cv, m, &s, ink),
            SlotKind::BatteryPct => {
                let t = format!("{}%", m.battery_pct);
                cv.txt_r(&mut fonts.med, s.x + s.w, CY, 12.5, &t, ink, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status_model::Rat;

    fn hits_notch(s: &Slot, w: f32) -> bool {
        overlaps(s.x, s.w, notch_bounds(w))
    }

    fn assert_disjoint(slots: &[Slot]) {
        for (i, a) in slots.iter().enumerate() {
            for b in &slots[i + 1..] {
                let overlap = a.x < b.x + b.w && b.x < a.x + a.w;
                assert!(!overlap, "{a:?} пересекается с {b:?}");
            }
        }
    }

    fn assert_notch_clear(slots: &[Slot], w: f32) {
        let (nl, nr) = notch_bounds(w);
        assert!(slots.iter().all(|s| !hits_notch(s, w)));
        assert_disjoint(slots);
        let time = slots.iter().find(|s| s.kind == SlotKind::Time).unwrap();
        assert!((time.w - TIME_W).abs() < 1e-3);
        assert!(time.x + time.w <= nl + 1e-3);
        assert!(slots.iter().all(|s| match s.kind {
            SlotKind::Time => true,
            SlotKind::Operator => s.x + s.w <= nl + 1e-3,
            _ => s.x >= nr - 1e-3,
        }));
    }

    #[test]
    fn notch_bounds_centered() {
        let (a, b) = notch_bounds(393.0);
        assert!((a - 168.5).abs() < 1e-4);
        assert!((b - 224.5).abs() < 1e-4);
        let (a2, b2) = notch_bounds(200.0);
        assert!((a2 - 72.0).abs() < 1e-4 && (b2 - 128.0).abs() < 1e-4);
    }

    #[test]
    fn demo_393_icons_right_of_notch_time_left() {
        let w = 393.0;
        let slots = layout(w, &BarModel::demo());
        assert_notch_clear(&slots, w);
        let time = slots.iter().find(|s| s.kind == SlotKind::Time).unwrap();
        assert!((time.x - SIDE_INSET).abs() < 1e-3);

        assert_eq!(
            slots.iter().map(|s| s.kind.clone()).collect::<Vec<_>>(),
            vec![
                SlotKind::Time,
                SlotKind::Operator,
                SlotKind::Alarm,
                SlotKind::Bt,
                SlotKind::Wifi,
                SlotKind::Rat,
                SlotKind::Signal,
                SlotKind::Battery,
                SlotKind::BatteryPct,
            ]
        );
        let pct = slots.iter().find(|s| s.kind == SlotKind::BatteryPct).unwrap();
        assert!((pct.x + pct.w - (w - RIGHT_INSET)).abs() < 1e-3);
        // Бейдж и «без звука» в демо не влезают правее капли — выкинуты как хвост.
        assert!(slots.iter().all(|s| s.kind != SlotKind::Badge && s.kind != SlotKind::Silent));
        let op = slots.iter().find(|s| s.kind == SlotKind::Operator).unwrap();
        assert!(op.x >= time.x + time.w, "оператор после времени");
        assert!(op.x + op.w <= notch_bounds(w).0, "оператор левее капли");
    }

    #[test]
    fn narrow_200_drops_overflow_and_keeps_notch_empty() {
        let w = 200.0;
        let slots = layout(w, &BarModel::demo());
        assert_notch_clear(&slots, w);
        let time = slots.iter().find(|s| s.kind == SlotKind::Time).unwrap();
        assert!((time.x - TIME_X).abs() < 1e-3);
        assert_eq!(
            slots.iter().map(|s| s.kind.clone()).collect::<Vec<_>>(),
            vec![
                SlotKind::Time,
                SlotKind::Battery,
                SlotKind::BatteryPct,
            ]
        );
    }

    #[test]
    fn width_160_shifts_time_left_of_notch_without_shrinking() {
        let w = 160.0;
        let slots = layout(w, &BarModel::demo());
        assert_notch_clear(&slots, w);
        let time = slots.iter().find(|s| s.kind == SlotKind::Time).unwrap();
        assert!(time.x <= TIME_X_MIN);
        assert!(slots.iter().all(|s| s.kind != SlotKind::Operator));
        assert_eq!(
            slots.iter().map(|s| s.kind.clone()).collect::<Vec<_>>(),
            vec![SlotKind::Time, SlotKind::BatteryPct]
        );
    }

    #[test]
    fn landscape_has_no_notch_gap_and_keeps_insets() {
        let w = 851.0;
        let mut m = BarModel::demo();
        m.silent = true;
        m.notif_count = 3;
        let slots = layout_for(w, true, &m);
        assert_disjoint(&slots);
        // Бейдж и «без звука» в портрете выкинуты, в ландшафте помещаются.
        assert!(slots.iter().any(|s| s.kind == SlotKind::Badge));
        assert!(slots.iter().any(|s| s.kind == SlotKind::Silent));
        let right = slots.iter().map(|s| s.x + s.w).fold(0.0, f32::max);
        assert!((w - right - SIDE_INSET).abs() < 1e-3);
        let time = slots.iter().find(|s| s.kind == SlotKind::Time).unwrap();
        assert!((time.x - SIDE_INSET).abs() < 1e-3);
        let op = slots.iter().find(|s| s.kind == SlotKind::Operator).unwrap();
        let first_right = slots.iter().filter(|s| s.x > op.x + op.w).map(|s| s.x).fold(f32::MAX, f32::min);
        assert!(op.x + op.w <= first_right);
        // Портрет прежний.
        assert_eq!(layout(393.0, &m), layout_for(393.0, false, &m));
    }

    #[test]
    fn rat_off_and_unknown_have_no_rat_slot() {
        let mut m = BarModel::demo();
        m.rat = Rat::Off;
        let slots = layout(393.0, &m);
        assert!(slots.iter().all(|s| s.kind != SlotKind::Rat));
        assert!(slots.iter().any(|s| s.kind == SlotKind::Signal));
        assert_notch_clear(&slots, 393.0);

        m.rat = Rat::Unknown;
        let slots = layout(393.0, &m);
        assert!(slots.iter().all(|s| s.kind != SlotKind::Rat));
        assert_notch_clear(&slots, 393.0);
    }

    #[test]
    fn unknown_battery_hides_percent() {
        let mut m = BarModel::demo();
        m.battery_pct = -1;
        let slots = layout(393.0, &m);
        assert!(slots.iter().all(|s| s.kind != SlotKind::BatteryPct));
        assert!(slots.iter().any(|s| s.kind == SlotKind::Battery));
        assert_notch_clear(&slots, 393.0);
    }

    #[test]
    fn operator_stays_left_even_with_full_right_group() {
        let mut m = BarModel::demo();
        m.operator = "MegaCom".into();
        m.notif_count = 12;
        let w = 393.0;
        let slots = layout(w, &m);
        assert_notch_clear(&slots, w);
        let op = slots.iter().find(|s| s.kind == SlotKind::Operator).expect("MegaCom виден");
        assert!(op.w >= OP_MIN && op.w <= OP_MAX);
        assert!(op.x + op.w <= notch_bounds(w).0 - OP_GAP + 1e-3);
        // Пустой оператор — слота нет.
        m.operator.clear();
        assert!(layout(w, &m).iter().all(|s| s.kind != SlotKind::Operator));
    }

    #[test]
    fn badge_absent_at_zero_and_label_caps_at_nine() {
        let mut m = BarModel::demo();
        m.notif_count = 0;
        m.bt = false;
        m.alarm = false;
        m.silent = false;
        m.operator.clear();
        assert!(layout(393.0, &m).iter().all(|s| s.kind != SlotKind::Badge));

        m.notif_count = 10;
        let slots = layout(393.0, &m);
        assert_notch_clear(&slots, 393.0);
        let b = slots.iter().find(|s| s.kind == SlotKind::Badge).unwrap();
        assert!(b.w > BADGE_H);
        assert!(BADGE_R * 2.0 < BADGE_H);
        assert_eq!(badge_label(10), "9+");
        assert_eq!(badge_label(9), "9");
        assert_eq!(badge_label(2), "2");
    }

    #[test]
    fn rat_labels_are_text() {
        assert_eq!(Rat::Lte.label(), "4G");
        assert_eq!(Rat::Nr.label(), "5G");
        assert!(!rat_visible(Rat::Off) && !rat_visible(Rat::Unknown));
        assert!(RAT_SIZE >= 12.0);
    }

    #[test]
    fn side_insets_are_symmetric_and_in_dp_range() {
        assert!((14.0..=16.0).contains(&SIDE_INSET));
        let w = 393.0;
        let slots = layout(w, &BarModel::demo());
        let time = slots.iter().find(|s| s.kind == SlotKind::Time).unwrap();
        assert!((time.x - SIDE_INSET).abs() < 1e-3);
        let right = slots.iter().map(|s| s.x + s.w).fold(0.0, f32::max);
        assert!((w - right - SIDE_INSET).abs() < 1e-3);
    }

    #[test]
    fn right_icons_have_equal_gaps() {
        let slots = layout(393.0, &BarModel::demo());
        let right: Vec<&Slot> = slots.iter().filter(|s| s.x >= notch_bounds(393.0).1).collect();
        for p in right.windows(2) {
            assert!((p[1].x - (p[0].x + p[0].w) - GAP).abs() < 1e-3);
        }
    }

    #[test]
    fn light_color_becomes_ink_scrim_is_breeze() {
        assert_eq!(SCRIM, [0xfc, 0xfc, 0xfc]);
        assert!((SCRIM_A - 0.92).abs() < 1e-6);
        assert_eq!(INK, [0x23, 0x26, 0x29]);
        assert_eq!(glyph_color([255, 255, 255]), INK);
        assert_eq!(glyph_color([220, 220, 220]), INK);
        assert_eq!(glyph_color([200, 200, 200]), [200, 200, 200]);
        assert_eq!(glyph_color(INK), INK);
    }
}
