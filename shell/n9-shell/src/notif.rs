// КОНТРАКТ: draw, on_act, on_swipe, content_height, ago, Ui.
// Список уведомлений: группы по приложению, смахивание, «Очистить», время, значок, пустое состояние.
// Кнопки действий рисует notif_act. Карточку плеера рисует mpris (высота входит в content_height).
// `h` в draw — высота панели (компакт ~590 или экран), не всегда 851. content_height от h не зависит.
use super::shade::{self, Pal};
use super::{mpris, notif_act, Act, Action, Hit, Notif, Shell};
use crate::draw::*;

/// Свёрнутая группа: одна строка, зона касания 48 dp.
const COLLAPSED_H: f32 = 48.0;
/// Пилюля кнопки ~36 dp, хит в notif_act — 48 dp. Слот не меньше хита.
const BTN_ROW_H: f32 = 48.0;
/// «Очистить всё»: хит не ниже 48 dp и целиком выше списка (низ хита == NOTIF_TOP).
const CLEAR_HIT_H: f32 = 48.0;
const CLEAR_PILL_W: f32 = 110.0;
const CLEAR_PILL_H: f32 = 32.0;
/// Центры строк развёрнутой карточки. line_h ≈ size×1.35 (12→16, 14→19, 13→18):
/// шаг больше суммы полувысот, иначе summary/body/«ещё» наезжают.
const CY_APP: f32 = 18.0;
const CY_SUM: f32 = 42.0;
const CY_BODY: f32 = 66.0;
const CY_MORE: f32 = 88.0;

#[derive(Default)]
pub(super) struct Ui {
    /// Имена приложений, свёрнутых в одну строку.
    pub collapsed: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Group {
    pub app: String,
    pub icon: String,
    pub ids: Vec<u32>,
}

pub(super) fn groups(ns: &[Notif]) -> Vec<Group> {
    let mut order: Vec<String> = vec![];
    for n in ns {
        if !order.iter().any(|a| a == &n.app) {
            order.push(n.app.clone());
        }
    }
    order
        .into_iter()
        .map(|app| {
            let items: Vec<&Notif> = ns.iter().filter(|n| n.app == app).collect();
            let icon = items.iter().find(|n| !n.icon.is_empty()).map(|n| n.icon.clone()).unwrap_or_default();
            let mut ids: Vec<u32> = items.iter().map(|n| n.id).collect();
            ids.sort_by_key(|id| std::cmp::Reverse(ns.iter().find(|n| n.id == *id).map(|n| n.ts_ms).unwrap_or(0)));
            Group { app, icon, ids }
        })
        .collect()
}

/// Раскладка развёрнутой карточки: низ текста, верх кнопок, полная высота.
struct Exp {
    btn_y: f32,
    h: f32,
}

fn exp_lay(rows: usize, count: usize) -> Exp {
    let ink_bottom = if count > 1 { CY_MORE + 8.0 } else { CY_BODY + 9.0 };
    let btn_y = ink_bottom + 12.0;
    let h = if rows == 0 { btn_y } else { btn_y + rows as f32 * BTN_ROW_H + 8.0 };
    Exp { btn_y, h }
}

fn card_h(shell: &Shell, g: &Group) -> f32 {
    if shell.nui.collapsed.iter().any(|a| a == &g.app) {
        return COLLAPSED_H;
    }
    let rows = g.ids.first().map(|id| notif_act::rows(&shell.nact, *id)).unwrap_or(0);
    exp_lay(rows, g.ids.len()).h
}

pub(super) fn content_height(shell: &Shell) -> f32 {
    let gs = groups(&shell.notifs);
    let cards: f32 = gs.iter().map(|g| card_h(shell, g) + 6.0).sum();
    mpris::height(&shell.mpris) + cards
}

/// Шапка и пустое состояние при высоте панели `panel_h`. Список — [NOTIF_TOP, panel_h − 100].
struct Chrome {
    label_cy: f32,
    pill_y: f32,
    hit_y: f32,
    list_top: f32,
    list_bot: f32,
    empty_cy: f32,
}

fn chrome(panel_h: f32) -> Chrome {
    let list_top = shade::NOTIF_TOP;
    let list_bot = shade::notif_bounds(panel_h).1;
    let hit_y = list_top - CLEAR_HIT_H;
    let pill_y = hit_y + (CLEAR_HIT_H - CLEAR_PILL_H) * 0.5;
    let label_cy = pill_y + CLEAR_PILL_H * 0.5;
    // size 15 → line_h 20. Центр полосы списка, глиф не ниже панели и не ниже lb.
    let half = 10.0;
    let mid = (list_top + list_bot) * 0.5;
    let lo = list_top + half;
    let hi = (list_bot.min(panel_h) - half).max(lo);
    Chrome { label_cy, pill_y, hit_y, list_top, list_bot, empty_cy: mid.clamp(lo, hi) }
}

pub(super) fn ago(ts_ms: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let m = ((now - ts_ms) / 60000).max(0);
    if m < 1 {
        "сейчас".into()
    } else if m < 60 {
        format!("{m} мин")
    } else if m < 1440 {
        format!("{} ч", m / 60)
    } else {
        format!("{} д", m / 1440)
    }
}

pub(super) fn draw(shell: &mut Shell, cv: &mut Cv, w: f32, h: f32, dy: f32) {
    let c = shade::pal(shell);
    let top = chrome(h);
    let lt = top.list_top;
    let lb = top.list_bot;
    let n = shell.notifs.len();
    let title = if n == 0 { "Уведомления".into() } else { format!("Уведомления · {n}") };
    let pill_x = w - 16.0 - CLEAR_PILL_W;
    // Заголовок не заходит на пилюлю: короткий «Уведомления» в эту ширину влезает без «…».
    let title_max = if n > 0 { (pill_x - 8.0 - 24.0).max(0.0) } else { (w - 32.0).max(0.0) };
    cv.txt_fit(&mut shell.r.fonts.med, 24.0, top.label_cy, 13.0, &title, title_max, c.text2, 1.0);
    if n > 0 {
        cv.pill(pill_x, top.pill_y, CLEAR_PILL_W, CLEAR_PILL_H, c.tile, 1.0);
        cv.txt_c(&mut shell.r.fonts.med, pill_x + CLEAR_PILL_W * 0.5, top.label_cy, 12.0, "Очистить всё", c.accent_d, 1.0);
        shell.hits_shade.push(Hit {
            x: pill_x - 4.0,
            y: top.hit_y + dy,
            w: CLEAR_PILL_W + 8.0,
            h: CLEAR_HIT_H,
            act: Act::ClearNotifs,
        });
    }
    let gs = groups(&shell.notifs);
    if gs.is_empty() && mpris::height(&shell.mpris) < 1.0 {
        cv.txt_c(&mut shell.r.fonts.reg, w / 2.0, top.empty_cy, 15.0, "Нет уведомлений", c.text2, 0.9);
        return;
    }
    cv.set_clip(Some([0.0, lt + dy, w, (lb - lt).max(0.0)]));
    let mut y = lt - shell.nscroll;
    let mh = mpris::draw(shell, cv, 16.0, y, w - 32.0, dy);
    y += mh;
    for g in &gs {
        let ch = card_h(shell, g);
        if y + ch >= lt && y <= lb {
            draw_group(shell, cv, g, 16.0, y, w - 32.0, ch, dy, &c);
        }
        y += ch + 6.0;
    }
    cv.set_clip(None);
}

fn draw_group(shell: &mut Shell, cv: &mut Cv, g: &Group, x0: f32, y: f32, w0: f32, ch: f32, dy: f32, c: &Pal) {
    let collapsed = shell.nui.collapsed.iter().any(|a| a == &g.app);
    let newest_id = g.ids.first().copied();
    let Some(id) = newest_id else { return };
    let Some(n) = shell.notifs.iter().find(|n| n.id == id).cloned() else { return };
    let count = g.ids.len();
    let app_name = g.app.clone();
    let icon = g.icon.clone();
    let ox = if shell.card_dx.0 == id { shell.card_dx.1 } else { 0.0 };
    let a = 1.0 - (ox.abs() / (w0 * 0.8)).min(0.65);
    let x = x0 + ox;
    let w = w0;
    cv.rr(x, y, w, ch, 8.0, c.border, a);
    cv.rr(x + 1.0, y + 1.0, w - 2.0, ch - 2.0, 7.0, c.tile, a);
    if let Some(ip) = shell.r.icons.path(&icon) {
        cv.app_icon_c(&ip, x + 28.0, y + 28.0, 22.0, a);
    } else {
        cv.circle(x + 28.0, y + 28.0, 14.0, c.accent, a);
        let l: String = app_name.chars().next().unwrap_or('?').to_uppercase().collect();
        cv.txt_c(&mut shell.r.fonts.med, x + 28.0, y + 28.0, 13.0, &l, WHITE, a);
    }
    let app = if count > 1 { format!("{app_name} · {count}") } else { app_name.clone() };
    let head_w = (w - 140.0).max(0.0);
    let body_w = (w - 64.0).max(0.0);
    cv.txt_fit(&mut shell.r.fonts.reg, x + 52.0, y + CY_APP, 12.0, &app, head_w, c.text2, a);
    cv.txt_r(&mut shell.r.fonts.reg, x + w - 12.0, y + CY_APP, 12.0, &ago(n.ts_ms), c.text2, a);
    let exp = if collapsed {
        cv.txt_fit(&mut shell.r.fonts.med, x + 52.0, y + 36.0, 13.0, &n.summary, body_w, c.text, a);
        None
    } else {
        let rows = notif_act::rows(&shell.nact, id);
        let lay = exp_lay(rows, count);
        cv.txt_fit(&mut shell.r.fonts.med, x + 52.0, y + CY_SUM, 14.0, &n.summary, body_w, c.text, a);
        cv.txt_fit(&mut shell.r.fonts.reg, x + 52.0, y + CY_BODY, 13.0, &n.body, body_w, c.text2, a);
        if count > 1 {
            cv.txt_fit(
                &mut shell.r.fonts.reg,
                x + 52.0,
                y + CY_MORE,
                12.0,
                &format!("ещё {}", count - 1),
                body_w,
                c.text2,
                a,
            );
        }
        Some(lay)
    };
    // Порядок хитов: Card, затем группа 48×48, кнопки последними (hit_test идёт с конца).
    shell.hits_shade.push(Hit { x: x0, y: y + dy, w: w0, h: ch, act: Act::Card(id) });
    if count > 1 {
        let gid = group_id(&app_name);
        shell.hits_shade.push(Hit { x: x0, y: y + dy, w: 48.0, h: 48.0, act: Act::Group(gid) });
    }
    if let Some(lay) = exp {
        notif_act::draw_buttons(shell, cv, id, x + 48.0, y + lay.btn_y, w - 60.0, dy);
    }
}

fn group_id(app: &str) -> u16 {
    app.bytes().fold(0u16, |h, b| h.wrapping_mul(31).wrapping_add(b as u16))
}

pub(super) fn on_act(shell: &mut Shell, act: &Act) -> bool {
    match act {
        Act::ClearNotifs => {
            shell.notifs.clear();
            shell.nui.collapsed.clear();
            shell.actions.push(Action::NotifDismissAll);
            true
        }
        Act::Group(id) => {
            if let Some(app) = groups(&shell.notifs).into_iter().find(|g| group_id(&g.app) == *id).map(|g| g.app) {
                if let Some(i) = shell.nui.collapsed.iter().position(|a| a == &app) {
                    shell.nui.collapsed.remove(i);
                } else {
                    shell.nui.collapsed.push(app);
                }
            }
            true
        }
        _ => false,
    }
}

/// Смахивание карточки закрывает всю группу этого уведомления.
pub(super) fn on_swipe(shell: &mut Shell, id: u32) {
    let app = shell.notifs.iter().find(|n| n.id == id).map(|n| n.app.clone());
    let ids: Vec<u32> = match &app {
        Some(app) => shell.notifs.iter().filter(|n| &n.app == app).map(|n| n.id).collect(),
        None => vec![id],
    };
    shell.notifs.retain(|n| !ids.contains(&n.id));
    if let Some(app) = app {
        shell.nui.collapsed.retain(|a| a != &app);
    }
    for i in ids {
        shell.actions.push(Action::NotifDismiss(i));
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn n(id: u32, app: &str) -> Notif {
        Notif { id, app: app.into(), icon: String::new(), summary: format!("s{id}"), body: "b".into(), ts_ms: id as i64 * 1000 }
    }

    #[test]
    fn groups_by_app_keep_order() {
        let v = vec![n(1, "Почта"), n(2, "Почта"), n(3, "Часы")];
        let g = groups(&v);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].app, "Почта");
        assert_eq!(g[0].ids.len(), 2);
        assert_eq!(g[1].ids.len(), 1);
    }

    #[test]
    fn swipe_drops_whole_group() {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        s.notifs = vec![n(1, "Почта"), n(2, "Почта"), n(3, "Часы")];
        on_swipe(&mut s, 1);
        assert_eq!(s.notifs.len(), 1);
        assert_eq!(s.notifs[0].id, 3);
        let a = s.take_actions();
        assert_eq!(a.iter().filter(|x| matches!(x, Action::NotifDismiss(_))).count(), 2);
    }

    #[test]
    fn ago_buckets() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        assert_eq!(ago(now), "сейчас");
        assert_eq!(ago(now - 120_000), "2 мин");
    }

    #[test]
    fn newer_ts_is_first_in_group() {
        let mut older = n(10, "Почта");
        older.ts_ms = 1_000;
        let mut newer = n(3, "Почта");
        newer.ts_ms = 50_000;
        let g = groups(&[older, newer]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].ids, vec![3, 10]);
    }

    #[test]
    fn content_height_ignores_panel_and_empty_is_zero_groups() {
        assert_eq!(groups(&[] as &[Notif]).len(), 0);
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        assert!(groups(&s.notifs).is_empty());
        let empty = content_height(&s);
        s.screen.1 = 590.0;
        assert_eq!(content_height(&s), empty);
        s.screen.1 = 851.0;
        assert_eq!(content_height(&s), empty);

        s.notifs = vec![n(1, "Почта")];
        s.mpris.present = true;
        let with = content_height(&s);
        s.screen.1 = 590.0;
        assert_eq!(content_height(&s), with);
        s.screen.1 = 400.0;
        assert_eq!(content_height(&s), with);

        // Лист на весь экран 916 dp: полоса списка = низ − отступ − NOTIF_TOP. MPRIS и одна группа влезают.
        let (lt, lb) = super::shade::notif_bounds(916.0);
        let vis = lb - lt;
        assert!((vis - (916.0 - super::shade::NOTIF_BOTTOM_PAD - super::shade::NOTIF_TOP)).abs() < f32::EPSILON);
        assert!(with <= vis, "mpris+group {with} > {vis}");
        super::notif_act::demo(&mut s);
        let with_btns = content_height(&s);
        s.screen.1 = 851.0;
        assert_eq!(content_height(&s), with_btns);
        // С кнопками действий список длиннее полосы: его листает nscroll.
        assert!(with_btns > with);
    }

    #[test]
    fn header_and_empty_stay_in_sheet() {
        let g = chrome(916.0);
        assert!((g.list_bot - g.list_top - (916.0 - super::shade::NOTIF_BOTTOM_PAD - super::shade::NOTIF_TOP)).abs() < f32::EPSILON);
        assert!(CLEAR_HIT_H >= 48.0);
        assert!(g.hit_y >= 0.0);
        // Хит полуоткрытый снизу: низ == верх карточек, общего y нет.
        assert!((g.hit_y + CLEAR_HIT_H - g.list_top).abs() < f32::EPSILON);
        assert!(g.pill_y >= g.hit_y && g.pill_y + CLEAR_PILL_H <= g.list_top);
        // Заголовок (size 13, line_h 18) выше карточек и внутри панели.
        assert!(g.label_cy - 9.0 >= 0.0 && g.label_cy + 9.0 <= g.list_top);
        assert!(g.label_cy < 916.0);
        let mid = (g.list_top + g.list_bot) * 0.5;
        assert!((g.empty_cy - mid).abs() < f32::EPSILON);
        assert!(g.empty_cy > g.list_top && g.empty_cy < g.list_bot);
        assert!(g.empty_cy + 10.0 <= 916.0);
    }
}
