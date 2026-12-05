//! Связка модели «Задач» ([`super::overview`]) с окнами, вводом и отрисовкой.
//!
//! Модель знает только числа (id карточек, пружины, позы). Здесь:
//! какие окна в ленте, куда рисовать каждое окно (сдвиг + масштаб около
//! центра карточки), декорации (фон, плитка, подписи, «Закрыть все»), и
//! исполнение эффектов модели (поднять, свернуть, закрыть, «Домой» в оболочку).
//!
//! Правило: во время любого перехода окно рисуется каждый кадр — его
//! `minimized`/`hidden` меняются только эффектами в конце, а пока режим
//! активен, окна рисует только [`push_scene`].

use std::{cell::RefCell, collections::HashMap, time::Instant};

use smithay::{
    desktop::{layer_map_for_output, WindowSurfaceType},
    wayland::seat::WaylandFocus,
    utils::{IsAlive, Logical, Point, Rectangle},
};

use crate::state::N9State;

use super::{
    overview::{Effect, Geo, Phase},
    DrawItem, ShellWindow,
};

/// Breeze (только цвета, не код KDE).
pub const BG: [f32; 3] = [0xef as f32 / 255.0, 0xf0 as f32 / 255.0, 0xf1 as f32 / 255.0];
pub const TILE: [f32; 3] = [0xfc as f32 / 255.0, 0xfc as f32 / 255.0, 0xfc as f32 / 255.0];
pub const TEXT: [f32; 3] = [0x23 as f32 / 255.0, 0x26 as f32 / 255.0, 0x29 as f32 / 255.0];
pub const TEXT2: [f32; 3] = [0x7f as f32 / 255.0, 0x8c as f32 / 255.0, 0x8d as f32 / 255.0];

pub const EMPTY_TEXT: &str = "Нет недавних приложений";
pub const CLOSE_ALL: &str = "Закрыть все";

/// One back-to-front entry of the frame.
pub enum SceneItem {
    Surface(DrawItem),
    Decor(Decor),
}

/// Compositor-drawn pieces of Recents. Logical (dp) output-local coordinates.
/// Colors are straight RGB plus an alpha. `key` keeps the render element id
/// stable from frame to frame, so damage is only what changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Decor {
    Fill {
        key: String,
        rect: Rectangle<f64, Logical>,
        rgb: [f32; 3],
        alpha: f32,
    },
    /// Masks outside a rounded rectangle's four corners, painted in `rgb`.
    Corners {
        key: String,
        rect: Rectangle<f64, Logical>,
        radius: f64,
        rgb: [f32; 3],
        alpha: f32,
    },
    /// Soft drop shadow under a card: nine-slice from one cached texture.
    /// `rect` is the card; the shadow extends `SHADOW_BLUR` dp beyond it.
    Shadow {
        key: String,
        rect: Rectangle<f64, Logical>,
        radius: f64,
        alpha: f32,
    },
    /// One line, centred on `cx`, top at `y`, ellipsized to `max_w`.
    Text {
        key: String,
        text: String,
        size: f64,
        cx: f64,
        y: f64,
        max_w: f64,
        rgb: [f32; 3],
        alpha: f32,
    },
    /// The «Закрыть все» button.
    Pill {
        rect: Rectangle<f64, Logical>,
        label: String,
        pressed: bool,
        alpha: f32,
    },
}

// ---------------------------------------------------------------- состояние

pub fn overview_active(state: &N9State) -> bool {
    state.shell.overview.is_active()
}

fn now_s(state: &N9State) -> f64 {
    state.shell.ov_epoch.elapsed().as_secs_f64()
}

/// Окна ленты, свежие первыми: видимые сверху вниз по стеку, затем свёрнутые.
/// Звонок в ленту не попадает (он всегда поверх и не закрывается смахом).
fn strip_ids(state: &N9State) -> Vec<u64> {
    let eligible = |win: &&ShellWindow| {
        win.mapped
            && win.window.alive()
            && !super::is_callui(&win.window)
            && !win.window.wl_surface().is_some_and(|s| crate::prelaunch::is_hidden(&s))
    };
    let shown = state
        .shell
        .windows
        .iter()
        .rev()
        .filter(eligible)
        .filter(|win| !win.minimized && !win.hidden);
    let parked = state
        .shell
        .windows
        .iter()
        .rev()
        .filter(eligible)
        .filter(|win| win.minimized || win.hidden);
    shown.chain(parked).map(|win| win.id).collect()
}

/// Слои оболочки, которые рисуются поверх задач и получают касания над ними:
/// статус-бар, шторка, OSD, всплывающее уведомление (`n9-popup`) и панель кнопок (`n9-gesture`).
/// Остальные Top/Overlay (клавиатура, меню, запасной слой задач) — под задачами.
pub(super) fn layer_above_overview(namespace: &str) -> bool {
    matches!(namespace, "n9-bar" | "n9-shade" | "n9-osd" | "n9-popup" | "n9-gesture")
}

/// Под пальцем то, что нарисовано поверх задач: шторка, статус-бар, OSD, звонок.
fn above_overview_at(state: &N9State, x: f64, y: f64) -> bool {
    let Some((surface, _)) = super::surface_at(state, Point::from((x, y))) else {
        return false;
    };
    let root = super::root_surface(&surface);
    if state
        .shell
        .windows
        .iter()
        .any(|win| super::is_callui(&win.window) && win.wl_surface().as_ref() == Some(&root))
    {
        return true;
    }
    let map = layer_map_for_output(&state.output);
    map.layer_for_surface(&surface, WindowSurfaceType::ALL)
        .is_some_and(|layer| layer_above_overview(layer.namespace()))
}

fn app_visible(state: &N9State) -> bool {
    state.shell.windows.iter().any(|win| {
        win.mapped
            && win.window.alive()
            && !win.minimized
            && !win.hidden
            && !super::is_callui(&win.window)
    })
}

/// Жест снизу может открыть «Задачи» — та же проверка, что в [`overview_begin_drag`].
/// Окно звонка и скрытый предзапуск не в счёт: над ними палец остаётся клиенту,
/// иначе жест захватит касание и не начнётся (B2).
pub fn overview_gesture_target(state: &N9State) -> bool {
    !crate::protocols::is_locked(state) && app_visible(state)
}

/// Новое окно появилось на экране: задачи уступают без эффектов. Окну звонка
/// (рисуется поверх задач) и скрытому предзапуску (его не видно) — не уступают (B3).
pub(super) fn window_mapped(state: &mut N9State, callui: bool, prelaunched: bool) {
    if callui || prelaunched {
        return;
    }
    abort(state);
}

/// Внешнее «свернуть» видимое окно: обзор уступает, кроме ухода домой — там
/// модель уже свернула всё сама, а сброс оборвал бы анимацию (B1).
pub(super) fn minimize_aborts_overview(phase: Phase) -> bool {
    !matches!(phase, Phase::Closed | Phase::ToHome)
}

/// Слоты задач больше не нужны (режим закрыт), но пальцы могут быть на стекле:
/// досмотреть их до up и выбросить, клиенту без down их не отдавать (M4).
fn retire_slots(state: &mut N9State) {
    let slots = std::mem::take(&mut state.shell.ov_slots);
    for slot in slots {
        if !state.shell.ov_stale_slots.contains(&slot) {
            state.shell.ov_stale_slots.push(slot);
        }
    }
}

fn geo(state: &N9State) -> Geo {
    let size = super::layout::output_logical_size(&state.output);
    let zone = super::current_zone(state);
    Geo::new(
        f64::from(size.w),
        f64::from(size.h),
        f64::from(zone.loc.x),
        f64::from(zone.loc.y),
        f64::from(zone.size.w),
        f64::from(zone.size.h),
    )
}

fn window_by_id(state: &N9State, id: u64) -> Option<&ShellWindow> {
    state.shell.windows.iter().find(|win| win.id == id)
}

/// Карточки — сами окна: убрать их собственные анимации, позу задаёт лента.
fn claim_windows(state: &mut N9State) {
    let ids = state.shell.overview.ids();
    for win in &mut state.shell.windows {
        if ids.contains(&win.id) {
            win.anim = None;
        }
    }
}

/// Свёрнутое и не анимируемое окно не рисуется: `hidden`.
fn settle_minimized(state: &mut N9State) {
    for win in &mut state.shell.windows {
        if win.minimized && win.anim.is_none() {
            win.hidden = true;
        }
    }
}

/// Исполнить эффекты модели. Безопасно звать после любого вызова модели.
fn apply_effects(state: &mut N9State) {
    let effects = state.shell.overview.take_effects();
    if effects.is_empty() {
        release_focus(state);
        return;
    }
    let mut stack_changed = false;
    for effect in effects {
        match effect {
            Effect::Activate(id) => {
                if let Some(idx) = state.shell.windows.iter().position(|win| win.id == id) {
                    let mut win = state.shell.windows.remove(idx);
                    if let Some(s) = win.window.wl_surface() {
                        crate::prelaunch::reveal(&s);
                    }
                    win.minimized = false;
                    if win.mapped {
                        win.hidden = false;
                    }
                    win.anim = None;
                    state.shell.windows.push(win);
                    stack_changed = true;
                }
            }
            Effect::MinimizeAll => {
                for win in &mut state.shell.windows {
                    if win.mapped && !super::is_callui(&win.window) {
                        win.minimized = true;
                        win.anim = None;
                    }
                }
                stack_changed = true;
            }
            Effect::Close(id) => {
                if let Some(toplevel) = window_by_id(state, id).and_then(|win| win.window.toplevel()) {
                    toplevel.send_close();
                }
            }
            Effect::HomeBus => crate::input::shell_home(state),
            Effect::Finished => {
                settle_minimized(state);
                retire_slots(state);
                stack_changed = true;
            }
        }
    }
    if stack_changed {
        super::focus::focus_top(state);
        crate::protocols::sync_toplevels(state);
    }
    release_focus(state);
    super::note_activity_redraw(state);
}

/// Задачи открылись: клавиатуру у окна забрать, экранную клавиатуру спрятать.
/// Пока режим активен, [`super::focus::focus_top`] фокус не отдаёт.
fn hold_focus(state: &mut N9State) {
    if state.shell.ov_focus_held {
        return;
    }
    state.shell.ov_focus_held = true;
    crate::input::dismiss_input_method(state);
    super::focus::focus_top(state);
}

/// Режим закрылся (в окно, домой, сброс): вернуть фокус верхнему окну.
fn release_focus(state: &mut N9State) {
    if !state.shell.ov_focus_held || state.shell.overview.is_active() {
        return;
    }
    state.shell.ov_focus_held = false;
    retire_slots(state);
    super::focus::focus_top(state);
}

/// Поворот/смена зоны: геометрия модели — по текущему выходу.
fn refresh_geo(state: &mut N9State) {
    if state.shell.overview.is_active() {
        let geo = geo(state);
        if state.shell.overview.geo() != geo {
            state.shell.overview.set_geo(geo);
            state.needs_redraw = true;
        }
    }
}

pub(super) fn sync_geo(state: &mut N9State) {
    refresh_geo(state);
}

/// Шаг пружин из таймера анимаций. true — кадр изменился.
pub(super) fn tick(state: &mut N9State, now: Instant) -> bool {
    if !state.shell.overview.animating() {
        state.shell.ov_last = None;
        return false;
    }
    let dt = state
        .shell
        .ov_last
        .map(|last| now.saturating_duration_since(last).as_secs_f64())
        .unwrap_or(1.0 / 60.0)
        .clamp(0.0, 0.05);
    state.shell.ov_last = Some(now);
    refresh_geo(state);
    state.shell.overview.tick(dt);
    apply_effects(state);
    if !state.shell.overview.animating() {
        state.shell.ov_last = None;
    }
    state.needs_redraw = true;
    true
}

/// Сбросить без эффектов (новое окно, блокировка, внешний переключатель).
pub(super) fn abort(state: &mut N9State) {
    if !state.shell.overview.is_active() {
        return;
    }
    state.shell.overview.abort();
    retire_slots(state);
    state.shell.ov_last = None;
    settle_minimized(state);
    release_focus(state);
    super::note_activity_redraw(state);
}

/// Окно исчезло (unmap/destroy): карточка уезжает, соседи сдвигаются.
pub(super) fn window_gone(state: &mut N9State, id: u64) {
    if !state.shell.overview.is_active() {
        return;
    }
    state.shell.overview.window_gone(id);
    apply_effects(state);
    super::note_activity_redraw(state);
}

pub fn overview_abort(state: &mut N9State) {
    abort(state);
}

// ---------------------------------------------------------------- жест от низа

/// Палец ушёл от нижнего края над приложением. false — режим не начат.
pub fn overview_begin_drag(state: &mut N9State, x0: f64, y0: f64) -> bool {
    if crate::protocols::is_locked(state) {
        return false;
    }
    // Новый жест во время ухода в окно/домой: переход довести мгновенно, иначе
    // палец уже захвачен, а модель отказывает (M2).
    if matches!(state.shell.overview.phase(), Phase::ToApp | Phase::ToHome) {
        state.shell.overview.finish_now();
        state.shell.ov_last = None;
        apply_effects(state);
    }
    let ids = strip_ids(state);
    if !app_visible(state) {
        return false;
    }
    let geo = geo(state);
    let now = now_s(state);
    if !state.shell.overview.begin_drag(geo, &ids, x0, y0, now) {
        return false;
    }
    claim_windows(state);
    hold_focus(state);
    state.shell.ov_last = None;
    super::note_activity_redraw(state);
    true
}

pub fn overview_drag_move(state: &mut N9State, x: f64, y: f64) {
    if state.shell.overview.phase() != Phase::Drag {
        return;
    }
    state.shell.overview.drag_move(x, y);
    state.needs_redraw = true;
}

/// Решение по скорости и положению. vx/vy в dp/с, `paused` — палец стоял.
pub fn overview_drag_release(state: &mut N9State, vx: f64, vy: f64, paused: bool) {
    if state.shell.overview.phase() != Phase::Drag {
        return;
    }
    let now = now_s(state);
    let release = state.shell.overview.drag_release(vx, vy, paused, now);
    tracing::debug!(?release, vx, vy, paused, "bottom gesture released");
    state.shell.ov_last = None;
    apply_effects(state);
    super::note_activity_redraw(state);
}

pub fn overview_drag_cancel(state: &mut N9State) {
    if state.shell.overview.phase() != Phase::Drag {
        return;
    }
    state.shell.overview.drag_cancel();
    state.shell.ov_last = None;
    apply_effects(state);
    super::note_activity_redraw(state);
}

// ---------------------------------------------------------------- кнопка / D-Bus

/// Показать (true) или закрыть (false) задачи: кнопка «Обзор», D-Bus, Alt+Tab.
pub fn overview_show(state: &mut N9State, show: bool) {
    if crate::protocols::is_locked(state) {
        return;
    }
    if show {
        let phase = state.shell.overview.phase();
        if matches!(phase, Phase::Open | Phase::Drag) {
            return;
        }
        if matches!(phase, Phase::ToApp | Phase::ToHome) {
            state.shell.overview.finish_now();
            apply_effects(state);
        }
        let ids = strip_ids(state);
        let visible = app_visible(state);
        let geo = geo(state);
        let now = now_s(state);
        state.shell.overview.open(geo, &ids, visible, now);
        claim_windows(state);
        hold_focus(state);
    } else {
        refresh_geo(state);
        state.shell.overview.close();
    }
    state.shell.ov_last = None;
    apply_effects(state);
    super::note_activity_redraw(state);
}

pub fn overview_toggle(state: &mut N9State) {
    let open = matches!(state.shell.overview.phase(), Phase::Open | Phase::Drag);
    overview_show(state, !open);
}

// ---------------------------------------------------------------- касания в задачах

/// Касание. true — слот забран задачами: клиентам и жестам он не идёт.
pub fn overview_touch_down(state: &mut N9State, slot: i32, x: f64, y: f64) -> bool {
    // Новый down на слоте значит, что прежний палец этого слота уже снят.
    state.shell.ov_stale_slots.retain(|known| *known != slot);
    refresh_geo(state);
    match state.shell.overview.phase() {
        Phase::ToApp | Phase::ToHome => {
            // Касание во время перехода: довести его мгновенно, касание — дальше.
            state.shell.overview.finish_now();
            state.shell.ov_last = None;
            apply_effects(state);
            false
        }
        Phase::Open => {
            if state.shell.overview.touch_free() && above_overview_at(state, x, y) {
                return false;
            }
            let now = now_s(state);
            if state.shell.overview.touch_down(slot, x, y, now) {
                if !state.shell.ov_slots.contains(&slot) {
                    state.shell.ov_slots.push(slot);
                }
                apply_effects(state);
                super::note_activity_redraw(state);
                true
            } else {
                false
            }
        }
        Phase::Closed | Phase::Drag => false,
    }
}

pub fn overview_owns_slot(state: &N9State, slot: i32) -> bool {
    state.shell.ov_slots.contains(&slot) || state.shell.ov_stale_slots.contains(&slot)
}

pub fn overview_touch_motion(state: &mut N9State, slot: i32, x: f64, y: f64) {
    if !state.shell.ov_slots.contains(&slot) {
        return;
    }
    let now = now_s(state);
    state.shell.overview.touch_motion(slot, x, y, now);
    super::note_activity_redraw(state);
}

/// TouchCancel: все слоты задач сбросить, жест от низа — обратно в окно.
pub fn overview_touch_cancel(state: &mut N9State) {
    state.shell.ov_stale_slots.clear();
    if !state.shell.overview.is_active() {
        state.shell.ov_slots.clear();
        return;
    }
    state.shell.ov_slots.clear();
    state.shell.overview.touch_cancel();
    if state.shell.overview.phase() == Phase::Drag {
        state.shell.overview.drag_cancel();
    }
    state.shell.ov_last = None;
    apply_effects(state);
    super::note_activity_redraw(state);
}

pub fn overview_touch_up(state: &mut N9State, slot: i32) {
    if state.shell.ov_stale_slots.contains(&slot) {
        state.shell.ov_stale_slots.retain(|known| *known != slot);
        return;
    }
    if !state.shell.ov_slots.contains(&slot) {
        return;
    }
    state.shell.ov_slots.retain(|known| *known != slot);
    let now = now_s(state);
    state.shell.overview.touch_up(slot, now);
    state.shell.ov_last = None;
    apply_effects(state);
    super::note_activity_redraw(state);
}

// ---------------------------------------------------------------- сцена

/// Фон, карточки (окна + плитка + углы + подпись), «Закрыть все», «пусто».
pub(super) fn push_scene(out: &mut Vec<SceneItem>, state: &N9State) {
    // Поворот при открытом обзоре: сцена по свежей геометрии, даже если
    // мутирующий путь (`refresh_geo`) ещё не прошёл. Копия модели — пара карточек.
    let fresh = geo(state);
    let mut rotated;
    let ov = if state.shell.overview.geo() == fresh {
        &state.shell.overview
    } else {
        rotated = state.shell.overview.clone();
        rotated.set_geo(fresh);
        &rotated
    };
    let geo = ov.geo();
    let screen = Rectangle::new(Point::from((0.0, 0.0)), (geo.w, geo.h).into());
    let scrim = ov.scrim_alpha();
    if scrim > 0.002 {
        out.push(SceneItem::Decor(Decor::Fill {
            key: "ov-scrim".into(),
            rect: screen,
            rgb: BG,
            alpha: scrim,
        }));
    }
    let poses = ov.poses();
    // Карточка 0 (свежая) поверх соседей: рисуем с конца.
    for pose in poses.iter().rev() {
        let Some(win) = window_by_id(state, pose.id) else {
            continue;
        };
        if !win.mapped || !win.window.alive() || pose.alpha <= 0.002 {
            continue;
        }
        let (x, y, w, h) = pose.rect(&geo);
        if x + w < 0.0 || x > geo.w || y + h < 0.0 || y > geo.h {
            continue;
        }
        let card = Rectangle::new(Point::from((x, y)), (w, h).into());
        let wgeo = win.window.geometry();
        if wgeo.size.w <= 0 || wgeo.size.h <= 0 {
            continue;
        }
        let gw = f64::from(wgeo.size.w);
        let gh = f64::from(wgeo.size.h);
        // Окно вписано в карточку (диалог меньше зоны не растягивается).
        let s = pose.s.min(w / gw).min(h / gh).max(0.01);
        let origin = super::xdg::placed_origin(state, &win.window);
        let gc = Point::<f64, Logical>::from((
            f64::from(origin.x + wgeo.loc.x) + gw / 2.0,
            f64::from(origin.y + wgeo.loc.y) + gh / 2.0,
        ));
        let c = Point::<f64, Logical>::from((pose.cx, pose.cy));
        if pose.shadow > 0.01 {
            out.push(SceneItem::Decor(Decor::Shadow {
                key: format!("ov-shadow-{}", pose.id),
                rect: card,
                radius: pose.radius,
                alpha: pose.shadow,
            }));
        }
        out.push(SceneItem::Decor(Decor::Fill {
            key: format!("ov-tile-{}", pose.id),
            rect: card,
            rgb: TILE,
            alpha: pose.alpha,
        }));
        let mut items = Vec::new();
        super::push_window_tree(&mut items, state, win, c - gc, c, s, pose.alpha, Some(card));
        out.extend(items.into_iter().map(SceneItem::Surface));
        if pose.radius * 2.75 >= 1.0 && scrim > 0.002 {
            out.push(SceneItem::Decor(Decor::Corners {
                key: format!("ov-corner-{}", pose.id),
                rect: card,
                radius: pose.radius,
                rgb: BG,
                alpha: scrim,
            }));
        }
        if pose.label_alpha > 0.01 {
            let (title, app_id) = super::xdg::toplevel_meta(&win.window);
            out.push(SceneItem::Decor(Decor::Text {
                key: format!("ov-label-{}", pose.id),
                text: app_label(&app_id, &title),
                size: 15.0,
                cx: pose.cx,
                y: y - 30.0,
                max_w: w,
                rgb: TEXT,
                alpha: pose.label_alpha,
            }));
        }
    }
    let chrome = ov.chrome_alpha();
    if chrome > 0.01 {
        if let Some((px, py, pw, ph)) = ov.pill_rect() {
            out.push(SceneItem::Decor(Decor::Pill {
                rect: Rectangle::new(Point::from((px, py)), (pw, ph).into()),
                label: CLOSE_ALL.into(),
                pressed: ov.pill_pressed(),
                alpha: chrome,
            }));
        }
        if ov.empty() {
            out.push(SceneItem::Decor(Decor::Text {
                key: "ov-empty".into(),
                text: EMPTY_TEXT.into(),
                size: 16.0,
                cx: geo.w / 2.0,
                y: geo.h / 2.0 - 12.0,
                max_w: geo.w - 48.0,
                rgb: TEXT2,
                alpha: chrome,
            }));
        }
    }
}

// ---------------------------------------------------------------- подписи

thread_local! {
    static LABELS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// Имя приложения: `Name[ru]`/`Name` из `<app_id>.desktop`, иначе заголовок, иначе app_id.
pub fn app_label(app_id: &str, title: &str) -> String {
    if !app_id.is_empty() {
        let cached = LABELS.with(|cache| cache.borrow().get(app_id).cloned());
        let name = cached.unwrap_or_else(|| {
            let name = desktop_name(app_id).unwrap_or_default();
            LABELS.with(|cache| {
                let mut cache = cache.borrow_mut();
                if cache.len() > 256 {
                    cache.clear();
                }
                cache.insert(app_id.to_string(), name.clone());
            });
            name
        });
        if !name.is_empty() {
            return name;
        }
    }
    if !title.trim().is_empty() {
        return title.trim().to_string();
    }
    if app_id.is_empty() {
        "Приложение".into()
    } else {
        app_id.rsplit('.').next().unwrap_or(app_id).to_string()
    }
}

fn desktop_name(app_id: &str) -> Option<String> {
    if app_id.contains('/') || app_id.contains("..") {
        return None;
    }
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(std::path::PathBuf::from(home).join(".local/share/applications"));
    }
    dirs.push("/usr/local/share/applications".into());
    dirs.push("/usr/share/applications".into());
    for dir in dirs {
        let path = dir.join(format!("{app_id}.desktop"));
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(name) = parse_desktop_name(&text) {
                return Some(name);
            }
        }
    }
    None
}

/// `Name[ru]` предпочтительнее `Name`; только секция `[Desktop Entry]`.
pub fn parse_desktop_name(text: &str) -> Option<String> {
    let mut in_entry = false;
    let mut name = None;
    let mut name_ru = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(value) = line.strip_prefix("Name[ru]=") {
            name_ru = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("Name=") {
            name = Some(value.trim().to_string());
        }
    }
    name_ru.or(name).filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::layer_above_overview;
    use super::{app_label, parse_desktop_name};
    use super::{
        overview_abort, overview_active, overview_begin_drag, overview_owns_slot, overview_show,
        overview_toggle, overview_touch_cancel, overview_touch_down,
    };

    #[test]
    fn popup_layer_is_above_overview() {
        for ns in ["n9-bar", "n9-shade", "n9-osd", "n9-popup", "n9-gesture"] {
            assert!(layer_above_overview(ns), "{ns}");
        }
        for ns in ["n9-home", "n9-recents", "n9-keyboard"] {
            assert!(!layer_above_overview(ns), "{ns}");
        }
    }

    #[test]
    fn desktop_name_prefers_russian_in_entry_section() {
        let text = "[Desktop Entry]\nName=Files\nName[ru]=Файлы\n[Desktop Action new]\nName=New\n";
        assert_eq!(parse_desktop_name(text).as_deref(), Some("Файлы"));
        let text = "[Desktop Entry]\nName=Clock\n";
        assert_eq!(parse_desktop_name(text).as_deref(), Some("Clock"));
        assert_eq!(parse_desktop_name("[Other]\nName=x\n"), None);
    }

    /// Живое состояние композитора без бэкенда: только модель задач, ввод и фокус.
    fn test_state() -> crate::state::N9State {
        use clap::Parser;
        use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
        static ENV: std::sync::Once = std::sync::Once::new();
        ENV.call_once(|| {
            if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
                let dir = std::env::temp_dir().join(format!("n9-comp-test-{}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                // SAFETY: один раз на процесс, до любых потоков композитора.
                unsafe { std::env::set_var("XDG_RUNTIME_DIR", dir) };
            }
        });
        let event_loop: &'static EventLoop<'static, crate::state::N9State> =
            Box::leak(Box::new(EventLoop::try_new().unwrap()));
        let display = Display::new().unwrap();
        let cli = crate::state::Cli::parse_from(["n9-comp", "--headless"]);
        crate::state::N9State::new(event_loop.handle(), event_loop.get_signal(), display, cli)
    }

    #[test]
    fn overview_refuses_lock_and_drops_slots_on_touch_cancel() {
        let mut state = test_state();

        // Блокировка: ни кнопка, ни Alt+Tab, ни жест обзор не открывают.
        crate::protocols::set_locked_for_test(&mut state, true);
        overview_show(&mut state, true);
        overview_toggle(&mut state);
        assert!(!overview_active(&state));
        assert!(!overview_begin_drag(&mut state, 196.0, 810.0));
        crate::protocols::set_locked_for_test(&mut state, false);

        // Без окон обзор открывается «с дома»; фокус клавиатуры снят.
        overview_show(&mut state, true);
        assert!(overview_active(&state));
        assert!(state.shell.ov_focus_held);
        assert!(overview_touch_down(&mut state, 5, 196.0, 400.0));
        assert!(overview_owns_slot(&state, 5));

        // TouchCancel: слот свободен, режим открыт, новый палец снова первый.
        overview_touch_cancel(&mut state);
        assert!(!overview_owns_slot(&state, 5));
        assert!(overview_active(&state));
        assert!(state.shell.overview.touch_free());
        assert!(overview_touch_down(&mut state, 6, 196.0, 400.0));
        overview_touch_cancel(&mut state);

        // Сброс (блокировка, внешний переключатель) возвращает фокус.
        overview_abort(&mut state);
        assert!(!overview_active(&state));
        assert!(!state.shell.ov_focus_held);
    }

    /// B3: скрытый предзапуск и окно звонка открытые задачи не закрывают,
    /// обычное новое окно — закрывает.
    #[test]
    fn prelaunched_or_callui_map_keeps_overview_open() {
        let mut state = test_state();
        overview_show(&mut state, true);
        assert!(overview_active(&state));
        super::window_mapped(&mut state, false, true);
        assert!(overview_active(&state), "скрытый предзапуск не закрывает задачи");
        super::window_mapped(&mut state, true, false);
        assert!(overview_active(&state), "окно звонка не закрывает задачи");
        super::window_mapped(&mut state, false, false);
        assert!(!overview_active(&state), "обычное окно закрывает задачи");
    }

    /// B1: при уходе домой внешнее «свернуть» обзор не рвёт; в остальных фазах — рвёт.
    #[test]
    fn minimize_during_home_transition_keeps_animation() {
        use super::super::overview::Phase;
        use super::minimize_aborts_overview;
        let mut state = test_state();
        overview_show(&mut state, true);
        // Открыты «с дома»: закрытие уводит домой анимацией.
        overview_show(&mut state, false);
        assert_eq!(state.shell.overview.phase(), Phase::ToHome);
        assert!(!minimize_aborts_overview(state.shell.overview.phase()));
        for phase in [Phase::Open, Phase::Drag, Phase::ToApp] {
            assert!(minimize_aborts_overview(phase), "{phase:?}");
        }
        assert!(!minimize_aborts_overview(Phase::Closed));

        // M2: жест снизу посреди ухода домой доводит переход, а не теряется.
        overview_begin_drag(&mut state, 196.0, 810.0);
        assert_eq!(state.shell.overview.phase(), Phase::Closed);
    }

    /// B2/M1: без видимого приложения жест снизу палец не крадёт, под локом — тоже;
    /// клавиатура в задачах только у окна звонка.
    #[test]
    fn bottom_gesture_needs_a_visible_app() {
        let mut state = test_state();
        assert!(!super::overview_gesture_target(&state));
        crate::protocols::set_locked_for_test(&mut state, true);
        assert!(!super::overview_gesture_target(&state));
        crate::protocols::set_locked_for_test(&mut state, false);
        overview_show(&mut state, true);
        assert!(super::super::focus::overview_key_focus(&state).is_none());
    }

    /// M4: палец задач, переживший закрытие режима, досматривается до up и не
    /// уходит клиенту; новый down того же слота снова обычный.
    #[test]
    fn slot_survives_overview_close_until_up() {
        use super::{overview_touch_motion, overview_touch_up};
        let mut state = test_state();
        overview_show(&mut state, true);
        assert!(overview_touch_down(&mut state, 3, 196.0, 400.0));
        overview_abort(&mut state);
        assert!(!overview_active(&state));
        assert!(overview_owns_slot(&state, 3), "палец ещё на стекле — его ход наш");
        overview_touch_motion(&mut state, 3, 200.0, 420.0);
        assert!(!overview_active(&state));
        overview_touch_up(&mut state, 3);
        assert!(!overview_owns_slot(&state, 3));

        // Закрытый режим, слот завис (up потерян): новый down освобождает его.
        overview_show(&mut state, true);
        assert!(overview_touch_down(&mut state, 4, 196.0, 400.0));
        overview_abort(&mut state);
        assert!(overview_owns_slot(&state, 4));
        assert!(!overview_touch_down(&mut state, 4, 196.0, 400.0));
        assert!(!overview_owns_slot(&state, 4));

        // TouchCancel сбрасывает и досматриваемые.
        overview_show(&mut state, true);
        assert!(overview_touch_down(&mut state, 5, 196.0, 400.0));
        overview_abort(&mut state);
        overview_touch_cancel(&mut state);
        assert!(!overview_owns_slot(&state, 5));
    }

    #[test]
    fn label_falls_back_to_title_then_app_id() {
        assert_eq!(app_label("n9.test.nonexistent", "Заголовок"), "Заголовок");
        assert_eq!(app_label("org.n9.Nothing", ""), "Nothing");
        assert_eq!(app_label("", ""), "Приложение");
    }
}
