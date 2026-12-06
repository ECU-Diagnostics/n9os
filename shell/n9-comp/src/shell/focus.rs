//! Keyboard focus and hit testing.
//!
//! Touch has no seat-wide focus; agent 4 hit-tests with [`surface_at`] using the
//! same stack. [`focus_top`] moves keyboard focus (and the xdg Activated state).

use std::time::Instant;

use smithay::{
    desktop::{
        layer_map_for_output,
        utils::{bbox_from_surface_tree, under_from_surface_tree},
        LayerSurface, PopupManager, WindowSurfaceType,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{IsAlive, Logical, Point, SERIAL_COUNTER},
    wayland::shell::wlr_layer::{KeyboardInteractivity, Layer as WlrLayer},
};

use crate::{protocols, state::N9State};

use super::{animation, layout, ShellWindow};

/// Windows allowed above the session lock: the call screen and the alarm ring.
pub(crate) const LOCK_ALLOWED_APP_IDS: [&str; 2] = ["n9-callui", "n9-alarm"];

pub(super) fn lock_allowed_app_id(app_id: &str) -> bool {
    LOCK_ALLOWED_APP_IDS.contains(&app_id)
}

pub fn focus_top(state: &mut N9State) {
    if state.shell.focusing {
        return;
    }
    state.shell.focusing = true;

    let target = desired_focus(state);
    let mut pending = Vec::new();
    for win in &state.shell.windows {
        let surface = win.wl_surface();
        let activate = win.mapped
            && !win.minimized
            && surface.as_ref().is_some()
            && target.as_ref() == surface.as_ref();
        if win.window.set_activated(activate) {
            if let Some(toplevel) = win.window.toplevel().cloned() {
                pending.push(toplevel);
            }
        }
    }
    for toplevel in pending {
        if crate::quiet::surface_quiet(toplevel.wl_surface()) {
            continue;
        }
        toplevel.send_pending_configure();
    }

    if let Some(keyboard) = state.seat.get_keyboard() {
        if !keyboard.is_grabbed() {
            let serial = SERIAL_COUNTER.next_serial();
            // Exclusive layer-shell keeps the keyboard while it is mapped.
            // Session lock stays on callui or the lock surface.
            let key_focus = if protocols::is_locked(state) {
                target
            } else if state.shell.overview.is_active() {
                // Задачи поверх всего: клавиатура ни у кого, экранная клавиатура скрыта.
                // Вернётся по закрытии (`recents::release_focus`). Исключение — окно
                // звонка: оно рисуется над задачами и принимает касания, значит и
                // клавиатуру (DTMF с физической клавиатуры, M1).
                overview_key_focus(state)
            } else {
                exclusive_keyboard_surface(state).or(target)
            };
            keyboard.set_focus(state, key_focus, serial);
        }
    }

    state.shell.focusing = false;
}

/// Фокус клавиатуры при открытых задачах: только видимое окно звонка.
pub(super) fn overview_key_focus(state: &N9State) -> Option<WlSurface> {
    topmost(state, |win| {
        win.mapped && !win.minimized && !win.hidden && super::is_callui(&win.window)
    })
    .and_then(|win| win.wl_surface())
}

/// Surface that should own the keyboard, if any.
pub(super) fn desired_focus(state: &N9State) -> Option<WlSurface> {
    if protocols::is_locked(state) {
        if let Some(callui) = topmost(state, |win| {
            win.mapped && !win.minimized && !win.hidden && super::is_callui(&win.window)
        }) {
            return callui.wl_surface();
        }
        return protocols::lock_wl_surface(state);
    }
    topmost(state, |win| win.mapped && !win.minimized && !win.hidden)
        .and_then(|win| win.wl_surface())
}

/// Окно с этой поверхностью свёрнуто или скрыто (например, после «Домой»).
pub fn surface_window_hidden(state: &N9State, surface: &WlSurface) -> bool {
    state.shell.windows.iter().any(|win| {
        win.wl_surface().as_ref() == Some(surface) && (win.minimized || win.hidden || !win.mapped)
    })
}

fn topmost<'a, F>(state: &'a N9State, pred: F) -> Option<&'a ShellWindow>
where
    F: Fn(&ShellWindow) -> bool,
{
    state
        .shell
        .windows
        .iter()
        .rev()
        .find(|win| win.window.alive() && pred(win))
}

/// Hit-test `pos` in output-local logical coordinates.
///
/// The returned point is the origin of the hit surface in that same space
/// (smithay `surface_under` location plus the window or layer origin). Pointer
/// and touch focus take that origin, not the position inside the surface.
pub fn surface_at(
    state: &N9State,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    let now = Instant::now();
    if protocols::is_locked(state) {
        for win in state.shell.windows.iter().rev() {
            if !super::is_callui(&win.window) {
                continue;
            }
            if let Some(hit) = hit_window(state, win, pos, now) {
                return Some(hit);
            }
        }
        let lock = protocols::lock_wl_surface(state)?;
        return under_from_surface_tree(&lock, pos, (0, 0), WindowSurfaceType::ALL)
            .map(|(surface, origin)| (surface, origin.to_f64()));
    }

    // Input-method popups are painted last. xdg popups sit above their parents
    // but are tested before the rest of the stack so menus receive the press.
    if let Some(hit) = hit_im_popup(state, pos) {
        return Some(hit);
    }
    if let Some(hit) = hit_xdg_popups(state, pos, now) {
        return Some(hit);
    }

    let layers = layer_hits(&state.output);
    if let Some(hit) = hit_band(&layers, WlrLayer::Overlay, pos) {
        return Some(hit);
    }
    if let Some(hit) = hit_band(&layers, WlrLayer::Top, pos) {
        return Some(hit);
    }
    // «Задачи»: окна нарисованы карточками, касания по ним забирает режим
    // (input). Здесь их нет, чтобы промах не ушёл клиенту под карточкой.
    // Звонок рисуется поверх задач — и касания у него.
    let overview = state.shell.overview.is_active();
    for win in state.shell.windows.iter().rev() {
        if overview && !super::is_callui(&win.window) {
            continue;
        }
        if let Some(hit) = hit_window(state, win, pos, now) {
            return Some(hit);
        }
    }
    if let Some(hit) = hit_band(&layers, WlrLayer::Bottom, pos) {
        return Some(hit);
    }
    hit_band(&layers, WlrLayer::Background, pos)
}

fn hit_window(
    state: &N9State,
    win: &ShellWindow,
    pos: Point<f64, Logical>,
    now: Instant,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    if animation::presentation(win, now).is_none() {
        return None;
    }
    let origin = drawn_surface_origin(state, win);
    win.window
        .surface_under(pos - origin.to_f64(), WindowSurfaceType::ALL)
        .map(|(surface, local)| (surface, (local + origin).to_f64()))
}

/// wl_surface origin from `push_window`: plan origin minus window geometry.
/// Жест «домой» больше не сдвигает окно для попаданий: во время жеста касания
/// принадлежат композитору, а после — окно на месте.
fn drawn_surface_origin(state: &N9State, win: &ShellWindow) -> Point<i32, Logical> {
    if win.window.toplevel().is_some() {
        super::xdg::placed_origin(state, &win.window)
    } else {
        let zone = layout::non_exclusive_zone(&state.output);
        super::window_surface_origin(&win.window, zone)
    }
}

struct LayerHit {
    layer: WlrLayer,
    surface: LayerSurface,
    origin: Point<i32, Logical>,
}

fn layer_hits(output: &smithay::output::Output) -> Vec<LayerHit> {
    let map = layer_map_for_output(output);
    // `layers` borrows the map; clone before `layer_geometry` borrows it again.
    let layers: Vec<LayerSurface> = map.layers().cloned().collect();
    layers
        .into_iter()
        .filter(|layer| layer.alive() && super::layer_is_mapped(layer))
        .filter_map(|layer| {
            let origin = map.layer_geometry(&layer)?.loc;
            Some(LayerHit {
                layer: layer.layer(),
                surface: layer,
                origin,
            })
        })
        .collect()
}

/// Topmost mapped layer with `keyboard-interactivity=exclusive`, if any.
/// `None` while the session is locked so callui and the lock surface keep the keyboard.
pub(crate) fn exclusive_keyboard_surface(state: &N9State) -> Option<WlSurface> {
    if protocols::is_locked(state) {
        return None;
    }
    let layers = layer_hits(&state.output);
    for band in [
        WlrLayer::Overlay,
        WlrLayer::Top,
        WlrLayer::Bottom,
        WlrLayer::Background,
    ] {
        for layer in layers.iter().rev().filter(|layer| layer.layer == band) {
            let mode = layer
                .surface
                .cached_state()
                .keyboard_interactivity;
            if mode == KeyboardInteractivity::Exclusive {
                return Some(layer.surface.wl_surface().clone());
            }
        }
    }
    None
}

fn hit_im_popup(
    state: &N9State,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    let popups = crate::input::im_popup_surfaces(state);
    for (surface, origin) in popups.into_iter().rev() {
        if !surface.alive() {
            continue;
        }
        let bbox = bbox_from_surface_tree(&surface, origin);
        if bbox.size.w <= 0 || bbox.size.h <= 0 {
            continue;
        }
        let x0 = bbox.loc.x as f64;
        let y0 = bbox.loc.y as f64;
        let x1 = x0 + bbox.size.w as f64;
        let y1 = y0 + bbox.size.h as f64;
        if pos.x >= x0 && pos.y >= y0 && pos.x < x1 && pos.y < y1 {
            return Some((surface, origin.to_f64()));
        }
    }
    None
}

fn hit_xdg_popups(
    state: &N9State,
    pos: Point<f64, Logical>,
    now: Instant,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    let layers = layer_hits(&state.output);
    for band in [WlrLayer::Overlay, WlrLayer::Top] {
        for layer in layers.iter().rev().filter(|layer| layer.layer == band) {
            if let Some(hit) = hit_popups_of(layer.surface.wl_surface(), layer.origin, pos) {
                return Some(hit);
            }
        }
    }
    let windows: &[ShellWindow] = if state.shell.overview.is_active() {
        &[]
    } else {
        &state.shell.windows
    };
    for win in windows.iter().rev() {
        if animation::presentation(win, now).is_none() {
            continue;
        }
        let Some(surface) = win.wl_surface() else {
            continue;
        };
        // `push_window`: geometry origin is placed wl_surface origin plus
        // `window.geometry().loc`, then `offset - popup.geometry().loc`.
        let anchor = drawn_surface_origin(state, win) + win.window.geometry().loc;
        if let Some(hit) = hit_popups_of(&surface, anchor, pos) {
            return Some(hit);
        }
    }
    for band in [WlrLayer::Bottom, WlrLayer::Background] {
        for layer in layers.iter().rev().filter(|layer| layer.layer == band) {
            if let Some(hit) = hit_popups_of(layer.surface.wl_surface(), layer.origin, pos) {
                return Some(hit);
            }
        }
    }
    None
}

/// `anchor + offset - popup.geometry().loc`, then `surface_under`.
fn hit_popups_of(
    parent: &WlSurface,
    anchor: Point<i32, Logical>,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    for (popup, offset) in PopupManager::popups_for_surface(parent) {
        let loc = anchor + offset - popup.geometry().loc;
        if let Some((surface, origin)) =
            under_from_surface_tree(popup.wl_surface(), pos, loc, WindowSurfaceType::ALL)
        {
            return Some((surface, origin.to_f64()));
        }
    }
    None
}

fn hit_band(
    layers: &[LayerHit],
    band: WlrLayer,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    for layer in layers.iter().rev().filter(|layer| layer.layer == band) {
        if let Some((surface, local)) = layer
            .surface
            .surface_under(pos - layer.origin.to_f64(), WindowSurfaceType::ALL)
        {
            return Some((surface, (local + layer.origin).to_f64()));
        }
    }
    None
}
