//! Text-input focus follows keyboard focus inside smithay.
//!
//! `parent_geometry`, `new_popup`, `dismiss_popup` and `popup_repositioned`
//! run while the input-method handle is locked (`activate_input_method`).
//! They only touch [`crate::input::InputHub`]. `im_popup_surfaces` is on the
//! shell draw path and must not call `draw_items` or lock the layer map.

use std::time::Instant;

use smithay::{
    desktop::{WindowSurfaceType, layer_map_for_output},
    reexports::{
        wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
            ContentHint, ContentPurpose,
        },
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, Rectangle, Size, SERIAL_COUNTER},
    wayland::{
        compositor::{self, SubsurfaceCachedState, with_states},
        input_method::{InputMethodHandler, PopupParent, PopupSurface},
        shell::xdg::{PopupCachedState, SurfaceCachedState, XdgPopupSurfaceData},
        text_input::TextInputActivation,
    },
};

use crate::{shell, state::N9State};

use super::events::output_logical_rect;

/// Input-method popups only. The pointer cursor is not a member of this list
/// and is not drawn: `InputHub::cursor` is remembered and never rendered.
pub fn im_popup_surfaces(state: &N9State) -> Vec<(WlSurface, Point<i32, Logical>)> {
    state
        .input_hub
        .popups
        .iter()
        .filter(|popup| popup.alive())
        .map(|popup| {
            let parent = popup
                .get_parent()
                .map(|parent| parent.location.loc)
                .unwrap_or_default();
            (popup.wl_surface().clone(), parent + popup.location())
        })
        .collect()
}

impl TextInputActivation for N9State {
    fn activated(&mut self, content_type: Option<(ContentHint, ContentPurpose)>) {
        self.input_hub.im_active = true;
        super::im_v1::on_text_input_activated(self, content_type);
    }

    fn deactivated(&mut self) {
        self.input_hub.im_active = false;
        super::im_v1::deactivate(self);
    }
}

thread_local! {
    /// Поле, у которого кнопка панели спрятала клавиатуру: повторное нажатие вернёт ей фокус.
    static HIDDEN_FOCUS: std::cell::RefCell<Option<WlSurface>> = const { std::cell::RefCell::new(None) };
}

/// Клавиатуру спрятала кнопка, и фокус с тех пор никуда не ушёл. Касание слоя без
/// клавиатуры (панель с кнопкой) не должно возвращать фокус окну: иначе второе нажатие
/// кнопки увидит фокус и не покажет клавиатуру.
pub fn hidden_by_button(state: &N9State) -> bool {
    use smithay::reexports::wayland_server::Resource;
    let unfocused = state.seat.get_keyboard().and_then(|k| k.current_focus()).is_none();
    unfocused && HIDDEN_FOCUS.with(|h| h.borrow().as_ref().is_some_and(|s| s.is_alive()))
}

/// Кнопка «Клавиатура» на панели оболочки — переключатель.
/// Клавиатура открыта — спрятать и запомнить поле. Спрятана кнопкой, а фокус с тех пор
/// никуда не ушёл — вернуть фокус полю: приложение снова включит text-input, клавиатура
/// выедет (касание кнопки — тап, проверка тапа в n9-keyboard пропустит).
pub fn toggle_input_method(state: &mut N9State) {
    use smithay::reexports::wayland_server::Resource;
    let focus = state.seat.get_keyboard().and_then(|k| k.current_focus());
    if dismiss_input_method(state) {
        HIDDEN_FOCUS.with(|h| *h.borrow_mut() = focus.filter(|s| s.is_alive()));
        return;
    }
    let saved = HIDDEN_FOCUS.with(|h| h.borrow_mut().take());
    let Some(surface) = saved.filter(|s| s.is_alive()) else { return };
    if crate::shell::surface_window_hidden(state, &surface) {
        // Окно с полем свернули («Домой»): не отдавать фокус невидимому окну.
        return;
    }
    if focus.is_some() {
        // Пользователь уже тапнул в другое место: туда не вмешиваемся.
        return;
    }
    if let Some(keyboard) = state.seat.get_keyboard() {
        keyboard.set_focus(state, Some(surface), SERIAL_COUNTER.next_serial());
        state.needs_redraw = true;
    }
}

/// Hide the on-screen keyboard.
///
/// True when text-input was active, a v1 context is open, or an input-method popup was mapped.
/// False when there was no keyboard to dismiss.
///
/// smithay 24647fc does not export `InputMethodHandle::deactivate_input_method`
/// (`pub(crate)`). `InputMethodSeat` only exposes `input_method()`. Leaving
/// keyboard focus is the public path that runs that deactivate for v2.
pub fn dismiss_input_method(state: &mut N9State) -> bool {
    let popup = state.input_hub.popups.iter().any(|popup| popup.alive());
    let active = state.input_hub.im_active;
    let v1 = super::im_v1::has_context(state);
    if !active && !popup && !v1 {
        return false;
    }
    // `deactivate_input_method` is pub(crate). `WlSurface::leave` is the public path that runs it.
    if let Some(keyboard) = state.seat.get_keyboard() {
        if keyboard.current_focus().is_some() {
            keyboard.set_focus(state, None, SERIAL_COUNTER.next_serial());
        }
    }
    super::im_v1::deactivate(state);
    state.input_hub.popups.clear();
    state.input_hub.im_active = false;
    state.needs_redraw = true;
    true
}

impl InputMethodHandler for N9State {
    fn new_popup(&mut self, surface: PopupSurface) {
        self.input_hub
            .popups
            .retain(|popup| popup.alive() && popup != &surface);
        self.input_hub.popups.push(surface);
        self.needs_redraw = true;
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        let before = self.input_hub.popups.len();
        self.input_hub
            .popups
            .retain(|popup| popup.alive() && popup != &surface);
        if self.input_hub.popups.len() != before {
            self.needs_redraw = true;
        }
    }

    fn popup_repositioned(&mut self, mut surface: PopupSurface) {
        let parent_surface = surface.get_parent().map(|parent| parent.surface.clone());
        if let Some(parent) = parent_surface {
            let location = self.parent_geometry(&parent);
            surface.set_parent(Some(PopupParent {
                surface: parent,
                location,
            }));
        }
        if let Some(existing) = self.input_hub.popups.iter_mut().find(|popup| *popup == &surface) {
            *existing = surface;
        } else {
            self.input_hub.popups.push(surface);
        }
        self.needs_redraw = true;
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        let fallback = output_logical_rect(self);
        let origin = global_origin(self, parent).unwrap_or(fallback.loc);
        let size = surface_size(self, parent).unwrap_or(fallback.size);
        Rectangle::new(origin, size)
    }
}

fn global_origin(state: &N9State, surface: &WlSurface) -> Option<Point<i32, Logical>> {
    let items = shell::draw_items(state, Instant::now());
    let mut node = surface.clone();
    let mut offset = Point::<i32, Logical>::from((0, 0));
    for _ in 0..32 {
        if let Some(item) = items.iter().find(|item| item.surface == node) {
            return Some(item.location + offset);
        }
        if let Some(parent) = compositor::get_parent(&node) {
            if parent == node {
                break;
            }
            offset += subsurface_offset(&node);
            node = parent;
            continue;
        }
        if let Some(parent) = xdg_popup_parent(&node) {
            if parent == node {
                break;
            }
            offset += popup_offset(&node, &parent);
            node = parent;
            continue;
        }
        break;
    }
    let map = layer_map_for_output(&state.output);
    let layer = map.layer_for_surface(&node, WindowSurfaceType::TOPLEVEL)?;
    let geo = map.layer_geometry(layer)?;
    Some(geo.loc + offset)
}

fn surface_size(state: &N9State, surface: &WlSurface) -> Option<Size<i32, Logical>> {
    if let Some(geo) = window_geometry(surface) {
        return Some(geo.size);
    }
    let map = layer_map_for_output(&state.output);
    let layer = map.layer_for_surface(surface, WindowSurfaceType::ALL)?;
    let geo = map.layer_geometry(layer)?;
    if geo.size.w > 0 && geo.size.h > 0 {
        Some(geo.size)
    } else {
        None
    }
}

fn window_geometry(surface: &WlSurface) -> Option<Rectangle<i32, Logical>> {
    with_states(surface, |states| {
        states.cached_state.get::<SurfaceCachedState>().current().geometry
    })
    .filter(|geo| geo.size.w > 0 && geo.size.h > 0)
}

fn subsurface_offset(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        states.cached_state.get::<SubsurfaceCachedState>().current().location
    })
}

fn popup_offset(child: &WlSurface, parent: &WlSurface) -> Point<i32, Logical> {
    let loc = with_states(child, |states| {
        states
            .cached_state
            .get::<PopupCachedState>()
            .current()
            .last_acked
            .map(|configure| configure.state.geometry.loc)
            .unwrap_or_default()
    });
    let window = window_geometry(parent).map(|geo| geo.loc).unwrap_or_default();
    loc + window
}

fn xdg_popup_parent(surface: &WlSurface) -> Option<WlSurface> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgPopupSurfaceData>()
            .and_then(|data| data.lock().ok()?.parent.clone())
    })
}
