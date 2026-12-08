//! Phone shell: one zone for every toplevel, layer bars, lock, and call UI.
//!
//! Draw order is back-to-front (index 0 is drawn first). Locations are
//! output-local logical wl_surface origins.

mod animation;
mod focus;
mod layer;
mod layout;
pub(crate) mod lock_auth;
pub mod overview;
mod recents;
mod xdg;

/// Новый configure окну после смены масштаба выхода (размер зоны в dp поменялся).
pub fn xdg_reconfigure(state: &crate::state::N9State, toplevel: &smithay::wayland::shell::xdg::ToplevelSurface) {
    xdg::reconfigure(state, toplevel, true);
}

pub use focus::{focus_top, surface_at, surface_window_hidden};
/// Recents palette (Breeze values), shared with the decoration renderer.
pub mod colors {
    pub use super::recents::{TEXT, TILE};
}
pub use recents::{
    overview_abort, overview_active, overview_begin_drag, overview_drag_cancel,
    overview_drag_move, overview_drag_release, overview_gesture_target, overview_owns_slot, overview_show, overview_toggle,
    overview_touch_cancel, overview_touch_down, overview_touch_motion, overview_touch_up, Decor, SceneItem,
};

use std::time::Instant;

use smithay::{
    backend::input::InputTime,
    desktop::{
        layer_map_for_output, LayerSurface, PopupGrab, PopupKind, PopupManager, PopupUngrabStrategy,
        Window,
    },
    output::Output,
    reexports::{calloop::RegistrationToken, wayland_server::protocol::wl_surface::WlSurface},
    utils::{IsAlive, Logical, Point, Rectangle, SERIAL_COUNTER},
    wayland::{
        compositor::{get_parent, get_role, with_surface_tree_downward, TraversalAction},
        seat::WaylandFocus,
        shell::{
            wlr_layer::Layer,
            xdg::{ToplevelSurface, XDG_POPUP_ROLE},
        },
    },
};

use crate::state::N9State;

use animation::Anim;

/// Tracked toplevels and the single animation timer.
pub struct ShellHub {
    windows: Vec<ShellWindow>,
    last_zone: Option<Rectangle<i32, Logical>>,
    anim_token: Option<RegistrationToken>,
    /// Set while the 16 ms callback is inside [`tick_animations`].
    anim_timer_firing: bool,
    /// `focus_top` must not re-enter itself from a configure.
    focusing: bool,
    /// xdg popup grab. Touch has no `PopupTouchGrab` in this smithay, so a
    /// down outside the popup tree dismisses it from here.
    popup_grab: Option<PopupGrab<N9State>>,
    /// Stable ids for [`overview`] cards.
    next_id: u64,
    /// «Задачи» — режим композитора; карточки — сами окна.
    pub(crate) overview: overview::Overview,
    /// Last overview spring step, `None` while it is at rest.
    ov_last: Option<Instant>,
    /// Model clock origin (seconds since).
    ov_epoch: Instant,
    /// Touch slots captured by open Recents (`i32::MIN` is the mouse).
    ov_slots: Vec<i32>,
    /// Пальцы задач, переживших закрытие режима: их motion/up выбрасываются.
    ov_stale_slots: Vec<i32>,
    /// Задачи сняли фокус клавиатуры и экранную клавиатуру; вернуть по закрытии.
    ov_focus_held: bool,
}

impl ShellHub {
    pub fn new() -> Self {
        Self {
            windows: Vec::new(),
            last_zone: None,
            anim_token: None,
            anim_timer_firing: false,
            focusing: false,
            popup_grab: None,
            next_id: 1,
            overview: overview::Overview::new(),
            ov_last: None,
            ov_epoch: Instant::now(),
            ov_slots: Vec::new(),
            ov_stale_slots: Vec::new(),
            ov_focus_held: false,
        }
    }
}

/// Remember the grab taken in `xdg::grab`. Replaces any previous one.
pub(super) fn store_popup_grab(state: &mut N9State, grab: PopupGrab<N9State>) {
    state.shell.popup_grab = Some(grab);
}

/// Dismiss an active popup grab when `hit` is not an xdg popup.
///
/// Returns whether the grab was dismissed. The caller should hit-test again.
pub fn dismiss_popup_on_touch(state: &mut N9State, hit: Option<&WlSurface>) -> bool {
    let Some(mut grab) = state.shell.popup_grab.take() else {
        return false;
    };
    if grab.has_ended() {
        return false;
    }
    if hit.is_some_and(surface_in_popup) {
        state.shell.popup_grab = Some(grab);
        return false;
    }
    grab.ungrab(PopupUngrabStrategy::All);
    if let Some(keyboard) = state.seat.get_keyboard() {
        if keyboard.is_grabbed() {
            keyboard.unset_grab(state);
        }
    }
    if let Some(pointer) = state.seat.get_pointer() {
        if pointer.is_grabbed() {
            pointer.unset_grab(state, SERIAL_COUNTER.next_serial(), InputTime::now());
        }
    }
    focus::focus_top(state);
    note_activity_redraw(state);
    true
}

fn surface_in_popup(surface: &WlSurface) -> bool {
    let mut node = Some(surface.clone());
    for _ in 0..32 {
        let Some(current) = node else {
            return false;
        };
        if get_role(&current) == Some(XDG_POPUP_ROLE) {
            return true;
        }
        node = get_parent(&current);
    }
    false
}

struct ShellWindow {
    /// Stable id for the overview model (never reused).
    id: u64,
    window: Window,
    mapped: bool,
    minimized: bool,
    hidden: bool,
    anim: Option<Anim>,
}

impl ShellWindow {
    fn wl_surface(&self) -> Option<WlSurface> {
        self.window.wl_surface().map(|surface| surface.into_owned())
    }
}

/// One surface for the renderer. `location` is the wl_surface origin.
///
/// The surface tree is drawn at `location + shift`, then scaled by
/// `extra_scale` about `pivot` (all logical, output-local). One pivot for the
/// whole tree and its popups: subsurfaces stay glued to their parent.
/// `crop` clips the result (a Recents card).
pub struct DrawItem {
    pub surface: WlSurface,
    pub location: Point<i32, Logical>,
    pub extra_scale: f64,
    pub alpha: f32,
    pub shift: Point<f64, Logical>,
    pub pivot: Option<Point<f64, Logical>>,
    pub crop: Option<Rectangle<f64, Logical>>,
}

impl DrawItem {
    pub fn plain(surface: WlSurface, location: Point<i32, Logical>) -> Self {
        Self {
            surface,
            location,
            extra_scale: 1.0,
            alpha: 1.0,
            shift: Point::from((0.0, 0.0)),
            pivot: None,
            crop: None,
        }
    }

    /// Drawn exactly where the client put it: what screencopy of one window may reuse.
    pub fn is_identity(&self) -> bool {
        (self.extra_scale - 1.0).abs() < 0.0001
            && self.shift.x == 0.0
            && self.shift.y == 0.0
            && self.crop.is_none()
    }
}

/// One mapped toplevel for foreign-toplevel-management.
pub struct FtmWindow {
    pub surface: WlSurface,
    pub title: String,
    pub app_id: String,
    pub activated: bool,
    pub minimized: bool,
}

/// Shell bookkeeping for a commit. Does not call `protocols::on_commit`.
pub fn on_commit(state: &mut N9State, surface: &WlSurface) {
    state.popups.commit(surface);
    state.popups.cleanup();
    sync_zone(state);

    let root = root_surface(surface);
    if is_popup(state, surface) {
        let _ = xdg::handle_toplevel_commit(state, surface, &root);
        if let Some(PopupKind::Xdg(popup)) = state.popups.find_popup(surface) {
            if !popup.is_initial_configure_sent() {
                if let Err(err) = popup.send_configure() {
                    tracing::debug!("popup configure deferred: {err}");
                }
            }
        }
        return;
    }
    if xdg::handle_toplevel_commit(state, surface, &root) {
        return;
    }
    let _ = layer::handle_layer_commit(state, surface, &root);
}

/// Drop shell state for a destroyed `wl_surface`. Idempotent with role destroy.
pub fn on_destroy(state: &mut N9State, surface: &WlSurface) {
    let removed_window = take_window(state, surface);
    let removed_layer = layer::unmap_wl_surface(state, surface);
    state.popups.cleanup();
    if removed_window || removed_layer {
        focus::focus_top(state);
    }
    note_activity_redraw(state);
}

/// Back-to-front surfaces. Popups follow their parent; they are not in the tree.
///
/// The same list as [`scene`] without decorations: frame callbacks,
/// presentation feedback and hit-testing see every card surface.
pub fn draw_items(state: &N9State, now: Instant) -> Vec<DrawItem> {
    scene(state, now)
        .into_iter()
        .filter_map(|item| match item {
            SceneItem::Surface(item) => Some(item),
            SceneItem::Decor(_) => None,
        })
        .collect()
}

/// Видимые окна снизу вверх: поверхность, прямоугольник геометрии на выходе и «сплошное ли»
/// (без анимации: может закрыть собой нижние). В «Задачах» окна нарисованы карточками не на своих
/// местах, поэтому там пусто: перекрытие не считаем.
pub fn window_rects(state: &N9State, now: Instant) -> Vec<(WlSurface, Rectangle<i32, Logical>, bool)> {
    if state.shell.overview.is_active() {
        return Vec::new();
    }
    state
        .shell
        .windows
        .iter()
        .filter_map(|win| {
            animation::presentation(win, now)?;
            let surface = win.wl_surface()?;
            let geo = win.window.geometry();
            let rect = Rectangle::new(xdg::placed_origin(state, &win.window) + geo.loc, geo.size);
            Some((surface, rect, win.anim.is_none()))
        })
        .collect()
}

/// Back-to-front scene: surfaces and compositor-drawn Recents decorations.
pub fn scene(state: &N9State, now: Instant) -> Vec<SceneItem> {
    let mut items: Vec<DrawItem> = Vec::new();
    if crate::protocols::is_locked(state) {
        if let Some(surface) = crate::protocols::lock_wl_surface(state) {
            items.push(DrawItem::plain(surface, Point::from((0, 0))));
        }
        for win in &state.shell.windows {
            if is_callui(&win.window) {
                push_window(&mut items, state, win, now);
            }
        }
        return items.into_iter().map(SceneItem::Surface).collect();
    }

    push_layer_band(&mut items, &state.output, Layer::Background, |_| true);
    push_layer_band(&mut items, &state.output, Layer::Bottom, |_| true);
    if state.shell.overview.is_active() {
        // Задачи выше слоёв оболочки: под ними клавиатура, меню, запасной слой задач.
        // Над ними только статус-бар, шторка и OSD. Экран блокировки — ветка выше.
        let under = |ns: &str| !recents::layer_above_overview(ns);
        push_layer_band(&mut items, &state.output, Layer::Top, under);
        push_layer_band(&mut items, &state.output, Layer::Overlay, under);
        let mut out: Vec<SceneItem> = items.drain(..).map(SceneItem::Surface).collect();
        recents::push_scene(&mut out, state);
        // Call UI stays above Recents, as above any app.
        for win in &state.shell.windows {
            if is_callui(&win.window) {
                push_window(&mut items, state, win, now);
            }
        }
        push_layer_band(&mut items, &state.output, Layer::Top, recents::layer_above_overview);
        push_layer_band(&mut items, &state.output, Layer::Overlay, recents::layer_above_overview);
        out.extend(items.into_iter().map(SceneItem::Surface));
        return out;
    }
    for win in &state.shell.windows {
        push_window(&mut items, state, win, now);
    }
    push_layer_band(&mut items, &state.output, Layer::Top, |_| true);
    push_layer_band(&mut items, &state.output, Layer::Overlay, |_| true);
    for (surface, location) in crate::input::im_popup_surfaces(state) {
        items.push(DrawItem::plain(surface, location));
    }
    items.into_iter().map(SceneItem::Surface).collect()
}

/// Mark a frame dirty and arm the 16 ms timer while an animation is running.
pub fn note_activity_redraw(state: &mut N9State) {
    state.needs_redraw = true;
    animation::sync_timer(state);
}

/// Unminimize, raise, and replay the open animation if the window was hidden.
pub fn ftm_activate(state: &mut N9State, surface: &WlSurface) {
    let Some(idx) = find_window(state, surface) else {
        return;
    };
    // A task switcher outside the compositor wins: leave Recents without
    // effects, then raise as usual. Unknown surface — Recents stays (B1).
    recents::abort(state);
    crate::prelaunch::reveal(surface);
    // Окно сейчас понадобится: клиент больше не «тихий» (n9-appd разморозит его по Activate/Foreground).
    let pid = crate::quiet::surface_pid(surface);
    if pid > 0 && crate::quiet::remove(pid) {
        tracing::info!(pid, "тихий клиент активирован");
        release_quiet(state, &[pid]);
    }
    let mut win = state.shell.windows.remove(idx);
    let now = Instant::now();
    // Only a window that is off screen opens from alpha 0. A visible one (or
    // one still shrinking away) continues from where it is: no flash.
    if win.mapped && win.hidden {
        win.anim = Some(Anim::open(now));
    } else if let Some(anim) = win.anim.filter(|anim| anim.kind == animation::AnimKind::Minimize) {
        win.anim = Some(anim.reversed(now));
    }
    win.minimized = false;
    if win.mapped {
        win.hidden = false;
    }
    state.shell.windows.push(win);
    focus::focus_top(state);
    note_activity_redraw(state);
}

/// Клиентов отпустили из «тихих» (разморожены): догнать отложенные configure и кадры.
pub fn release_quiet(state: &mut N9State, pids: &[i32]) {
    if pids.is_empty() {
        return;
    }
    let toplevels: Vec<_> = state
        .shell
        .windows
        .iter()
        .filter(|w| w.wl_surface().is_some_and(|s| pids.contains(&crate::quiet::surface_pid(&s))))
        .filter_map(|w| w.window.toplevel().cloned())
        .collect();
    for toplevel in &toplevels {
        xdg::reconfigure(state, toplevel, false);
    }
    note_activity_redraw(state);
}

/// Reverse the open animation, then drop the window from the draw list.
pub fn ftm_minimize(state: &mut N9State, surface: &WlSurface) {
    let Some(idx) = find_window(state, surface) else {
        return;
    };
    {
        let win = &state.shell.windows[idx];
        // Уже свёрнутое (уход домой из задач свернул всё сам) — ничего не рвать (B1).
        if !win.mapped || win.minimized {
            return;
        }
    }
    if recents::minimize_aborts_overview(state.shell.overview.phase()) {
        recents::abort(state);
    }
    let win = &mut state.shell.windows[idx];
    win.minimized = true;
    win.hidden = false;
    win.anim = Some(Anim::minimize(Instant::now()));
    focus::focus_top(state);
    note_activity_redraw(state);
}

/// Ask the client to close. The window stays until it unmaps.
pub fn ftm_close(state: &mut N9State, surface: &WlSurface) {
    let Some(idx) = find_window(state, surface) else {
        return;
    };
    // Фоновое приложение n9-appd морозит (cgroup.freeze) и просит не слать ему событий:
    // такое не прочтёт просьбу закрыться никогда. Сначала снять «тишину» и попросить
    // n9-appd разморозить его и не морозить, пока закрывается; close ляжет в сокет и
    // будет прочитан сразу после разморозки.
    let pid = crate::quiet::surface_pid(surface);
    if pid > 0 {
        // как в ftm_activate: отложенные за «тишину» configure догнать сейчас
        if crate::quiet::remove(pid) {
            release_quiet(state, &[pid]);
        }
        std::thread::spawn(move || {
            let r = zbus::blocking::Connection::session().and_then(|c| {
                c.call_method(
                    Some("org.n9os.AppManager"),
                    "/org/n9os/AppManager",
                    Some("org.n9os.AppManager"),
                    "ClosingPid",
                    &(pid,),
                )
                .map(|_| ())
            });
            if let Err(e) = r {
                eprintln!("n9-comp: n9-appd ClosingPid({pid}): {e}");
            }
        });
    }
    if let Some(toplevel) = state.shell.windows[idx].window.toplevel() {
        toplevel.send_close();
    }
}

/// Mapped toplevels, bottom to top, including minimized ones.
pub fn ftm_windows(state: &N9State) -> Vec<FtmWindow> {
    let focus = focus::desired_focus(state);
    state
        .shell
        .windows
        .iter()
        .filter_map(|win| {
            if !win.mapped || !win.window.alive() {
                return None;
            }
            let surface = win.wl_surface()?;
            let (title, app_id) = xdg::toplevel_meta(&win.window);
            let app_id = crate::prelaunch::ftm_app_id(&surface, app_id);
            let activated = !win.minimized && focus.as_ref() == Some(&surface);
            Some(FtmWindow {
                surface,
                title,
                app_id,
                activated,
                minimized: win.minimized,
            })
        })
        .collect()
}

pub(super) fn current_zone(state: &N9State) -> Rectangle<i32, Logical> {
    layout::non_exclusive_zone(&state.output)
}

/// Fallback origin used by hit-testing until it calls [`xdg::placed_origin`].
/// Apps fill the zone, so this matches the plan. Dialogs and fullscreen do not.
pub(super) fn window_surface_origin(
    window: &Window,
    zone: Rectangle<i32, Logical>,
) -> Point<i32, Logical> {
    zone.loc - window.geometry().loc
}

/// Geometry and visibility of one mapped window, for per-window capture.
pub struct WindowShot {
    /// Window geometry inside its surface (`loc` is the offset from the surface origin).
    pub geometry: Rectangle<i32, Logical>,
    /// On screen, not minimized and not animating: the output frame shows it as it is.
    pub visible: bool,
}

pub fn window_shot_info(state: &N9State, surface: &WlSurface) -> Option<WindowShot> {
    let win = state
        .shell
        .windows
        .iter()
        .find(|win| win.mapped && win.window.alive() && win.wl_surface().as_ref() == Some(surface))?;
    Some(WindowShot {
        geometry: win.window.geometry(),
        visible: !win.minimized
            && !win.hidden
            && win.anim.is_none()
            && !state.shell.overview.is_active(),
    })
}

/// app_id окна, которому принадлежит `surface` (корень дерева поверхностей).
pub(crate) fn app_id_of(state: &N9State, surface: &WlSurface) -> Option<String> {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    let win = state.shell.windows.iter().find(|win| win.wl_surface().as_ref() == Some(&root))?;
    Some(xdg::toplevel_meta(&win.window).1)
}

pub(super) fn is_callui(window: &Window) -> bool {
    window
        .wl_surface()
        .is_some_and(|surface| lock_auth::surface_allowed(&surface, &xdg::toplevel_meta(window).1))
}

/// Окно с этой поверхностью и app_id вправе быть над замком (имя + подлинный бинарь клиента).
pub(crate) fn lock_allowed_window(surface: &WlSurface, app_id: &str) -> bool {
    lock_auth::surface_allowed(surface, app_id)
}

pub(super) fn layer_is_mapped(layer: &LayerSurface) -> bool {
    layer.cached_state().last_acked.is_some()
}

/// Reconfigure every toplevel when the non-exclusive zone rectangle changes.
pub(super) fn sync_zone(state: &mut N9State) {
    let zone = current_zone(state);
    if zone.size.w <= 0 || zone.size.h <= 0 {
        return;
    }
    if state.shell.last_zone == Some(zone) {
        return;
    }
    state.shell.last_zone = Some(zone);
    tracing::debug!(?zone, "app zone changed");
    recents::sync_geo(state);
    let toplevels: Vec<ToplevelSurface> = state
        .shell
        .windows
        .iter()
        .filter_map(|win| win.window.toplevel().cloned())
        .collect();
    for toplevel in toplevels {
        xdg::reconfigure(state, &toplevel, false);
    }
    note_activity_redraw(state);
}

pub(super) fn enter_window(output: &Output, window: &Window) {
    let Some(root) = window.wl_surface() else {
        return;
    };
    visit_tree(&root, |surface| output.enter(surface));
    for (popup, _) in PopupManager::popups_for_surface(&root) {
        visit_tree(popup.wl_surface(), |surface| output.enter(surface));
    }
}

pub(super) fn leave_surface_tree(output: &Output, root: &WlSurface) {
    if !root.alive() {
        return;
    }
    visit_tree(root, |surface| output.leave(surface));
    for (popup, _) in PopupManager::popups_for_surface(root) {
        let surface = popup.wl_surface().clone();
        if surface.alive() {
            visit_tree(&surface, |surface| output.leave(surface));
        }
    }
}

pub(super) fn remove_window(state: &mut N9State, surface: &WlSurface) {
    if !take_window(state, surface) {
        return;
    }
    state.popups.cleanup();
    focus::focus_top(state);
    note_activity_redraw(state);
}

fn take_window(state: &mut N9State, surface: &WlSurface) -> bool {
    let Some(idx) = find_window(state, surface) else {
        return false;
    };
    let win = state.shell.windows.remove(idx);
    recents::window_gone(state, win.id);
    true
}

fn find_window(state: &N9State, surface: &WlSurface) -> Option<usize> {
    state
        .shell
        .windows
        .iter()
        .position(|win| win.wl_surface().as_ref() == Some(surface))
}

fn root_surface(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    root
}

fn is_popup(state: &N9State, surface: &WlSurface) -> bool {
    get_role(surface) == Some(XDG_POPUP_ROLE) || state.popups.find_popup(surface).is_some()
}

fn visit_tree(root: &WlSurface, mut visit: impl FnMut(&WlSurface)) {
    with_surface_tree_downward(
        root,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |surface, _, _| visit(surface),
        |_, _, _| true,
    );
}

fn push_window(items: &mut Vec<DrawItem>, state: &N9State, win: &ShellWindow, now: Instant) {
    let Some((scale, alpha)) = animation::presentation(win, now) else {
        return;
    };
    let origin = xdg::placed_origin(state, &win.window);
    let geo = win.window.geometry();
    let center = Point::<f64, Logical>::from((
        f64::from(origin.x + geo.loc.x) + f64::from(geo.size.w) / 2.0,
        f64::from(origin.y + geo.loc.y) + f64::from(geo.size.h) / 2.0,
    ));
    push_window_tree(items, state, win, Point::from((0.0, 0.0)), center, scale, alpha, None);
}

/// The window and its popups, moved by `shift` and scaled by `scale` about `pivot`.
#[allow(clippy::too_many_arguments)]
fn push_window_tree(
    items: &mut Vec<DrawItem>,
    state: &N9State,
    win: &ShellWindow,
    shift: Point<f64, Logical>,
    pivot: Point<f64, Logical>,
    scale: f64,
    alpha: f32,
    crop: Option<Rectangle<f64, Logical>>,
) {
    let Some(surface) = win.wl_surface() else {
        return;
    };
    let origin = xdg::placed_origin(state, &win.window);
    let geometry_origin = origin + win.window.geometry().loc;
    let identity = (scale - 1.0).abs() < 0.0001;
    let item = |surface: WlSurface, location: Point<i32, Logical>| DrawItem {
        surface,
        location,
        extra_scale: scale,
        alpha,
        shift,
        pivot: if identity { None } else { Some(pivot) },
        crop,
    };
    items.push(item(surface.clone(), origin));
    // `popups_for_surface` is front-to-back. This list is back-to-front.
    // Offset is inside the parent window geometry, not the output.
    let popups: Vec<_> = PopupManager::popups_for_surface(&surface).collect();
    for (popup, offset) in popups.into_iter().rev() {
        items.push(item(
            popup.wl_surface().clone(),
            geometry_origin + offset - popup.geometry().loc,
        ));
    }
}

fn push_layer_band(
    items: &mut Vec<DrawItem>,
    output: &Output,
    band: Layer,
    keep: impl Fn(&str) -> bool,
) {
    let map = layer_map_for_output(output);
    // Collect first: `layers_on` borrows the map, and so does `layer_geometry`.
    let layers: Vec<LayerSurface> = map.layers_on(band).cloned().collect();
    let drawn: Vec<(WlSurface, Point<i32, Logical>)> = layers
        .iter()
        .filter(|layer| layer.alive() && layer_is_mapped(layer) && keep(layer.namespace()))
        .filter_map(|layer| {
            let loc = map.layer_geometry(layer)?.loc;
            Some((layer.wl_surface().clone(), loc))
        })
        .collect();
    drop(map);
    for (surface, loc) in drawn {
        items.push(DrawItem::plain(surface.clone(), loc));
        let popups: Vec<_> = PopupManager::popups_for_surface(&surface).collect();
        for (popup, offset) in popups.into_iter().rev() {
            items.push(DrawItem::plain(
                popup.wl_surface().clone(),
                loc + offset - popup.geometry().loc,
            ));
        }
    }
}
