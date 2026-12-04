//! wlr-layer-shell. Exclusive zones come from the clients; arrange runs on commit.

use smithay::{
    desktop::{layer_map_for_output, LayerSurface as DesktopLayerSurface, WindowSurfaceType},
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::SERIAL_COUNTER,
    wayland::{
        compositor::with_states,
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
                WlrLayerShellHandler, WlrLayerShellState,
            },
            xdg::PopupSurface,
        },
    },
};

use crate::state::N9State;

use super::xdg;

impl WlrLayerShellHandler for N9State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        _output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        // One panel. A null or foreign wl_output still maps onto `state.output`.
        let desktop = DesktopLayerSurface::new(surface, namespace);
        {
            let mut map = layer_map_for_output(&self.output);
            if let Err(err) = map.map_layer(&desktop) {
                tracing::warn!("layer map: {err}");
            }
        }
        // map_layer arranges, but the initial configure waits for the first commit.
        super::sync_zone(self);
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        // The parent is attached after xdg::new_popup, which refuses to configure
        // without one. The initial configure goes out from here.
        xdg::configure_popup(self, &popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        unmap_wlr(self, &surface);
    }
}

/// `true` when `root` is a layer surface on the panel.
pub(super) fn handle_layer_commit(
    state: &mut N9State,
    surface: &WlSurface,
    root: &WlSurface,
) -> bool {
    let mut map = layer_map_for_output(&state.output);
    let Some(layer) = map
        .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
        .cloned()
    else {
        return false;
    };
    if surface != root {
        return true;
    }

    let initial_sent = with_states(root, |states| {
        states
            .data_map
            .get::<LayerSurfaceData>()
            .map(|data| data.lock().unwrap().initial_configure_sent)
            .unwrap_or(true)
    });
    map.cleanup();
    map.arrange();
    if !initial_sent {
        layer.layer_surface().send_configure();
    }
    let cached = layer.cached_state();
    let exclusive = cached.last_acked.is_some()
        && cached.keyboard_interactivity == KeyboardInteractivity::Exclusive;
    let focus_surface = layer.wl_surface().clone();
    drop(map);
    super::sync_zone(state);
    if exclusive {
        grant_exclusive_keyboard(state, &focus_surface);
    }
    true
}

/// Unmap a layer whose `wl_surface` was destroyed. Returns whether one was removed.
pub(super) fn unmap_wl_surface(state: &mut N9State, surface: &WlSurface) -> bool {
    let had_focus = keyboard_focus_is(state, surface);
    let removed = {
        let mut map = layer_map_for_output(&state.output);
        let layer = map
            .layers()
            .find(|layer| layer.wl_surface() == surface)
            .cloned();
        if let Some(layer) = layer {
            map.unmap_layer(&layer);
            true
        } else {
            false
        }
    };
    if removed {
        super::sync_zone(state);
        if had_focus {
            super::focus::focus_top(state);
        }
    }
    removed
}

fn unmap_wlr(state: &mut N9State, surface: &WlrLayerSurface) {
    let wl = surface.wl_surface().clone();
    let had_focus = keyboard_focus_is(state, &wl);
    let removed = {
        let mut map = layer_map_for_output(&state.output);
        let layer = map
            .layers()
            .find(|layer| layer.layer_surface() == surface)
            .cloned();
        if let Some(layer) = layer {
            map.unmap_layer(&layer);
            true
        } else {
            false
        }
    };
    if removed {
        super::sync_zone(state);
        if had_focus {
            super::focus::focus_top(state);
        }
        super::note_activity_redraw(state);
    }
}

/// Exclusive layer-shell takes the keyboard on commit, without a touch.
/// OnDemand is left to the touch path. None never steals from a window.
/// Session lock is untouched so n9-callui keeps focus.
fn grant_exclusive_keyboard(state: &mut N9State, surface: &WlSurface) {
    if crate::protocols::is_locked(state) {
        return;
    }
    let target = super::focus::exclusive_keyboard_surface(state).unwrap_or_else(|| surface.clone());
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    if keyboard.is_grabbed() {
        return;
    }
    if keyboard.current_focus().as_ref() == Some(&target) {
        return;
    }
    keyboard.set_focus(state, Some(target), SERIAL_COUNTER.next_serial());
}

fn keyboard_focus_is(state: &N9State, surface: &WlSurface) -> bool {
    state
        .seat
        .get_keyboard()
        .and_then(|keyboard| keyboard.current_focus())
        .as_ref()
        == Some(surface)
}
