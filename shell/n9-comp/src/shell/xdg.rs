//! Xdg toplevel placement and popup positioner.
//!
//! Phone windows come from [`super::layout::plan_toplevel`]: a normal toplevel
//! is maximized to the non-exclusive zone, a parented dialog is not, and
//! fullscreen (no parent) covers the output. Popup geometry is the positioner
//! rectangle, then [`PositionerState::get_unconstrained_geometry`] against the
//! output expressed in the parent window-geometry coordinates.

use std::cell::Cell;

use smithay::{
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output, PopupKeyboardGrab,
        PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window,
    },
    input::{pointer::Focus, Seat},
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode,
            shell::server::xdg_toplevel,
        },
        wayland_server::protocol::{wl_output::WlOutput, wl_seat, wl_surface::WlSurface},
    },
    utils::{Logical, Point, Rectangle, Serial, Size},
    wayland::{
        compositor::with_states,
        seat::WaylandFocus,
        shell::xdg::{
            PopupSurface, PositionerState, SurfaceCachedState, ToplevelStateSet, ToplevelSurface,
            XdgShellHandler, XdgShellState, XdgToplevelSurfaceData,
        },
    },
};

use crate::state::N9State;

use super::{animation::Anim, layout};

/// `set_fullscreen` / `unset_fullscreen` for one toplevel.
///
/// `Cell` because the surface `data_map` only hands out `&T`.
pub struct ClientFullscreen(pub Cell<bool>);

/// Last `zxdg_toplevel_decoration_v1.set_mode`. `None` after `unset_mode`.
struct ClientDecoration(Cell<Option<Mode>>);

impl XdgShellHandler for N9State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface.clone());
        self.output.enter(surface.wl_surface());
        let id = self.shell.next_id;
        self.shell.next_id += 1;
        self.shell.windows.push(super::ShellWindow {
            id,
            window,
            mapped: false,
            minimized: false,
            hidden: false,
            anim: None,
        });
        // Zone bookkeeping first. `reconfigure` after it wins if `sync_zone`
        // still sends the old maximized+fullscreen configure.
        super::sync_zone(self);
        reconfigure(self, &surface, true);
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|pending| {
            pending.geometry = positioner.get_geometry();
            pending.positioner = positioner;
        });
        // Layer-shell parents are attached after this callback. Configuring
        // now would stick: a later configure is rejected unless reactive.
        configure_popup(self, &surface);
        if let Err(err) = self.popups.track_popup(PopupKind::from(surface)) {
            tracing::warn!("popup not tracked: {err}");
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let previous = surface.with_pending_state(|pending| pending.geometry);
        surface.with_pending_state(|pending| {
            pending.geometry = positioner.get_geometry();
            pending.positioner = positioner;
        });
        unconstrain_popup(self, &surface);
        let updated = surface.with_pending_state(|pending| pending.geometry);
        // `send_repositioned` is the configure (it carries the reposition token).
        // A second `send_configure` would emit a configure without the token.
        surface.send_repositioned(token);
        if updated != previous {
            tracing::debug!("popup repositioned");
        }
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat): Option<Seat<N9State>> = Seat::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };

        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
        // smithay 24647fc has no PopupTouchGrab. The grab is stored so a touch
        // down outside the popup tree can dismiss it.
        super::store_popup_grab(self, grab);
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        reconfigure(self, &surface, true);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        // The plan keeps a parent-less window maximized. Do not float it.
        reconfigure(self, &surface, true);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        set_fullscreen_want(surface.wl_surface(), true);
        reconfigure(self, &surface, true);
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        set_fullscreen_want(surface.wl_surface(), false);
        reconfigure(self, &surface, true);
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        super::ftm_minimize(self, surface.wl_surface());
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        super::remove_window(self, surface.wl_surface());
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.popups.cleanup();
        self.needs_redraw = true;
    }

    fn app_id_changed(&mut self, _surface: ToplevelSurface) {
        // n9-callui can take the lock focus as soon as the id is set.
        super::focus_top(self);
        super::note_activity_redraw(self);
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        reconfigure(self, &surface, false);
    }
}

impl smithay::wayland::shell::xdg::decoration::XdgDecorationHandler for N9State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        reconfigure(self, &toplevel, true);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: Mode) {
        set_requested_decoration(toplevel.wl_surface(), Some(mode));
        reconfigure(self, &toplevel, true);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        set_requested_decoration(toplevel.wl_surface(), None);
        reconfigure(self, &toplevel, true);
    }
}

/// One toplevel configure. `force` always sends; otherwise only pending changes
/// (and the initial configure, if it has not gone out yet).
pub(crate) fn reconfigure(state: &N9State, toplevel: &ToplevelSurface, force: bool) {
    let plan = toplevel_plan(state, toplevel);
    if plan.size.w <= 0 || plan.size.h <= 0 {
        return;
    }
    let decoration = pick_decoration(
        requested_decoration(toplevel.wl_surface()),
        toplevel.parent().is_some(),
    );
    toplevel.with_pending_state(|pending| {
        pending.size = Some(plan.size);
        pending.bounds = Some(plan.size);
        apply_shell_states(&mut pending.states, plan.maximized, plan.fullscreen);
        pending.decoration_mode = Some(decoration);
    });
    // Замороженному клиенту (n9-appd) configure не шлём; при разморозке — `shell::release_quiet`.
    if crate::quiet::surface_quiet(toplevel.wl_surface()) {
        return;
    }
    let sent = if force || !toplevel.is_initial_configure_sent() {
        toplevel.send_configure();
        true
    } else {
        toplevel.send_pending_configure().is_some()
    };
    if sent {
        tracing::debug!(
            size = ?(plan.size.w, plan.size.h),
            origin = ?(plan.origin.x, plan.origin.y),
            plan.maximized,
            plan.fullscreen,
            "toplevel reconfigure"
        );
    }
}

/// wl_surface origin for a toplevel: plan geometry origin minus window geometry.
pub(crate) fn placed_origin(state: &N9State, window: &Window) -> Point<i32, Logical> {
    let Some(toplevel) = window.toplevel() else {
        return Point::from((0, 0));
    };
    let origin = toplevel_plan(state, toplevel).origin;
    origin - window.geometry().loc
}

/// Unconstrain, then send the initial configure when the parent is already set.
pub(super) fn configure_popup(state: &N9State, popup: &PopupSurface) {
    unconstrain_popup(state, popup);
    if popup.get_parent_surface().is_none() || popup.is_initial_configure_sent() {
        return;
    }
    if let Err(err) = popup.send_configure() {
        tracing::debug!("popup configure: {err}");
    }
}

/// Output rectangle in the immediate parent's window-geometry coordinates.
pub(super) fn unconstrain_popup(state: &N9State, popup: &PopupSurface) {
    let kind = PopupKind::Xdg(popup.clone());
    let Ok(root) = find_popup_root_surface(&kind) else {
        return;
    };
    let Some(geometry_origin) = parent_geometry_origin(state, &root) else {
        return;
    };
    // `get_popup_toplevel_coords` is the parent popup's offset inside the
    // toplevel geometry (zero for a direct child). Subtract it once, and the
    // toplevel geometry origin once. Do not subtract either again.
    let target = constraint_target(
        layout::output_rect(&state.output),
        geometry_origin,
        get_popup_toplevel_coords(&kind),
    );
    popup.with_pending_state(|pending| {
        pending.geometry = pending.positioner.get_unconstrained_geometry(target);
    });
}

fn toplevel_plan(state: &N9State, toplevel: &ToplevelSurface) -> layout::ToplevelPlan {
    let (requested, min_size, max_size) = client_constraints(toplevel);
    layout::plan_toplevel(
        layout::output_rect(&state.output),
        super::current_zone(state),
        requested,
        min_size,
        max_size,
        toplevel.parent().is_some(),
        fullscreen_want(toplevel.wl_surface()),
    )
}

fn client_constraints(
    toplevel: &ToplevelSurface,
) -> (Size<i32, Logical>, Size<i32, Logical>, Size<i32, Logical>) {
    with_states(toplevel.wl_surface(), |states| {
        let mut cache = states.cached_state.get::<SurfaceCachedState>();
        let pending = cache.pending();
        let requested = positive_size(pending.geometry.map(|geo| geo.size));
        (requested, pending.min_size, pending.max_size)
    })
}

/// Both axes positive, otherwise the client did not request a size.
fn positive_size(size: Option<Size<i32, Logical>>) -> Size<i32, Logical> {
    match size {
        Some(size) if size.w > 0 && size.h > 0 => size,
        _ => Size::from((0, 0)),
    }
}

fn parent_geometry_origin(state: &N9State, root: &WlSurface) -> Option<Point<i32, Logical>> {
    if let Some(win) = state
        .shell
        .windows
        .iter()
        .find(|win| win.wl_surface().as_ref() == Some(root))
    {
        // Geometry top-left, not the wl_surface origin and not always `zone.loc`.
        let toplevel = win.window.toplevel()?;
        return Some(toplevel_plan(state, toplevel).origin);
    }
    let map = layer_map_for_output(&state.output);
    let layer = map
        .layers()
        .find(|layer| layer.wl_surface() == root)
        .cloned()?;
    Some(map.layer_geometry(&layer)?.loc)
}

fn constraint_target(
    output: Rectangle<i32, Logical>,
    geometry_origin: Point<i32, Logical>,
    popup_in_toplevel: Point<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let mut target = output;
    target.loc -= geometry_origin;
    target.loc -= popup_in_toplevel;
    target
}

fn apply_shell_states(states: &mut ToplevelStateSet, maximized: bool, fullscreen: bool) {
    if maximized {
        states.set(xdg_toplevel::State::Maximized);
    } else {
        states.unset(xdg_toplevel::State::Maximized);
    }
    if fullscreen {
        states.set(xdg_toplevel::State::Fullscreen);
    } else {
        states.unset(xdg_toplevel::State::Fullscreen);
    }
}

fn pick_decoration(requested: Option<Mode>, has_parent: bool) -> Mode {
    if let Some(mode) = requested {
        return mode;
    }
    if has_parent {
        Mode::ClientSide
    } else {
        Mode::ServerSide
    }
}

fn fullscreen_want(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<ClientFullscreen>()
            .is_some_and(|flag| flag.0.get())
    })
}

fn set_fullscreen_want(surface: &WlSurface, want: bool) {
    with_states(surface, |states| {
        states
            .data_map
            .get_or_insert(|| ClientFullscreen(Cell::new(false)))
            .0
            .set(want);
    });
}

fn requested_decoration(surface: &WlSurface) -> Option<Mode> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<ClientDecoration>()
            .and_then(|mode| mode.0.get())
    })
}

fn set_requested_decoration(surface: &WlSurface, mode: Option<Mode>) {
    with_states(surface, |states| {
        states
            .data_map
            .get_or_insert(|| ClientDecoration(Cell::new(None)))
            .0
            .set(mode);
    });
}

pub(super) fn toplevel_meta(window: &Window) -> (String, String) {
    let Some(surface) = window.wl_surface() else {
        return (String::new(), String::new());
    };
    with_states(&surface, |states| {
        let data = states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .map(|data| data.lock().unwrap());
        let title = data
            .as_ref()
            .and_then(|role| role.title.clone())
            .unwrap_or_default();
        let app_id = data
            .as_ref()
            .and_then(|role| role.app_id.clone())
            .unwrap_or_default();
        (title, app_id)
    })
}

pub(super) fn handle_toplevel_commit(
    state: &mut N9State,
    surface: &WlSurface,
    root: &WlSurface,
) -> bool {
    let Some(idx) = state
        .shell
        .windows
        .iter()
        .position(|win| win.wl_surface().as_ref() == Some(root))
    else {
        return false;
    };

    let window = state.shell.windows[idx].window.clone();
    window.on_commit();
    super::enter_window(&state.output, &window);

    if surface != root {
        return true;
    }

    if let Some(toplevel) = window.toplevel() {
        reconfigure(state, toplevel, false);
    }

    let mapped_now = window
        .toplevel()
        .is_some_and(|toplevel| toplevel.with_committed_state(|committed| committed.is_some()));
    let was_mapped = state.shell.windows[idx].mapped;

    if mapped_now && !was_mapped {
        // C29: предзапуск решается до обзора — скрытое окно задачи не закрывает (B3).
        let prelaunched = crate::prelaunch::on_map(root, &state.display_handle);
        // Подлинность для замка: бинарь клиента читаем один раз, до любых проверок is_callui.
        super::lock_auth::record_exe(root, &state.display_handle);
        // A new window always shows up on top: Recents steps aside without effects.
        super::recents::window_mapped(state, super::is_callui(&window), prelaunched);
        let Some(idx) = state
            .shell
            .windows
            .iter()
            .position(|win| win.wl_surface().as_ref() == Some(root))
        else {
            return true;
        };
        let mut win = state.shell.windows.remove(idx);
        win.mapped = true;
        win.minimized = false;
        win.hidden = false;
        win.anim = Some(Anim::open(std::time::Instant::now()));
        tracing::debug!(app_id = %toplevel_meta(&win.window).1, "xdg toplevel mapped");
        // C29: предзапущенное окно — под всеми, свёрнуто, без анимации и фокуса.
        if prelaunched {
            win.minimized = true;
            win.hidden = true;
            win.anim = None;
            state.shell.windows.insert(0, win);
            return true;
        }
        state.shell.windows.push(win);
        super::focus_top(state);
        super::note_activity_redraw(state);
    } else if !mapped_now && was_mapped {
        let (wl_surface, id) = {
            let win = &mut state.shell.windows[idx];
            win.mapped = false;
            win.minimized = false;
            win.hidden = true;
            win.anim = None;
            (win.wl_surface(), win.id)
        };
        super::recents::window_gone(state, id);
        if let Some(wl_surface) = wl_surface {
            super::leave_surface_tree(&state.output, &wl_surface);
        }
        tracing::debug!("xdg toplevel unmapped");
        super::focus_top(state);
        super::note_activity_redraw(state);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{
        apply_shell_states, constraint_target, pick_decoration, positive_size, ClientFullscreen,
    };
    use smithay::{
        reexports::wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode,
            shell::server::xdg_toplevel,
        },
        utils::{Logical, Point, Rectangle, Size},
        wayland::shell::xdg::ToplevelStateSet,
    };
    use std::cell::Cell;

    #[test]
    fn constraint_target_subtracts_each_origin_once() {
        let output = Rectangle::from_size(Size::from((393, 851)));
        let geometry_origin = Point::from((0, 30));
        let direct = constraint_target(output, geometry_origin, Point::from((0, 0)));
        assert_eq!(direct.loc, Point::from((0, -30)));
        assert_eq!(direct.size, output.size);

        // Nested popup whose parent sits at the same offset as the zone.
        // Subtracting the geometry origin a second time would be y = -90.
        let nested = constraint_target(output, geometry_origin, Point::from((8, 30)));
        assert_eq!(nested.loc, Point::from((-8, -60)));
    }

    #[test]
    fn placed_origin_plus_geometry_loc_is_plan_origin() {
        let plan_origin: Point<i32, Logical> = Point::from((12, 40));
        let geometry_loc: Point<i32, Logical> = Point::from((-8, -4));
        let surface = plan_origin - geometry_loc;
        assert_eq!(surface, Point::from((20, 44)));
        assert_eq!(surface + geometry_loc, plan_origin);
    }

    #[test]
    fn requested_size_needs_both_axes() {
        assert_eq!(positive_size(None), Size::from((0, 0)));
        assert_eq!(
            positive_size(Some(Size::from((200, 0)))),
            Size::from((0, 0))
        );
        assert_eq!(
            positive_size(Some(Size::from((200, 120)))),
            Size::from((200, 120))
        );
    }

    #[test]
    fn decoration_respects_request_then_dialog_default() {
        assert_eq!(pick_decoration(None, false), Mode::ServerSide);
        assert_eq!(pick_decoration(None, true), Mode::ClientSide);
        assert_eq!(
            pick_decoration(Some(Mode::ClientSide), false),
            Mode::ClientSide
        );
        assert_eq!(
            pick_decoration(Some(Mode::ServerSide), true),
            Mode::ServerSide
        );
    }

    #[test]
    fn shell_states_toggle_without_dropping_activated() {
        let mut states = ToplevelStateSet::default();
        states.set(xdg_toplevel::State::Activated);
        apply_shell_states(&mut states, true, false);
        assert!(states.contains(xdg_toplevel::State::Maximized));
        assert!(!states.contains(xdg_toplevel::State::Fullscreen));
        assert!(states.contains(xdg_toplevel::State::Activated));
        apply_shell_states(&mut states, false, true);
        assert!(!states.contains(xdg_toplevel::State::Maximized));
        assert!(states.contains(xdg_toplevel::State::Fullscreen));
        assert!(states.contains(xdg_toplevel::State::Activated));
        apply_shell_states(&mut states, false, false);
        assert!(!states.contains(xdg_toplevel::State::Maximized));
        assert!(!states.contains(xdg_toplevel::State::Fullscreen));
        assert!(states.contains(xdg_toplevel::State::Activated));
    }

    #[test]
    fn phone_menu_stays_at_the_anchor_when_the_zone_is_inset() {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_positioner::{
            Anchor, ConstraintAdjustment, Gravity,
        };
        use smithay::wayland::shell::xdg::PositionerState;

        // Status bar pushes geometry origin to y=30. The output in parent
        // window-geometry coordinates starts at y=-30, so an 80×40 popup at
        // (8, 8) is inside and slide/flip must not move it.
        let output = Rectangle::from_size(Size::from((393, 851)));
        let target = constraint_target(output, Point::from((0, 30)), Point::from((0, 0)));
        let positioner = PositionerState {
            rect_size: Size::from((80, 40)),
            anchor_rect: Rectangle::new(Point::from((8, 8)), Size::from((16, 16))),
            anchor_edges: Anchor::TopLeft,
            gravity: Gravity::BottomRight,
            constraint_adjustment: ConstraintAdjustment::SlideX
                | ConstraintAdjustment::SlideY
                | ConstraintAdjustment::FlipX
                | ConstraintAdjustment::FlipY,
            ..PositionerState::default()
        };
        let geo = positioner.get_unconstrained_geometry(target);
        assert_eq!(geo.loc, Point::from((8, 8)));
        assert_eq!(geo.size, Size::from((80, 40)));
    }

    #[test]
    fn fullscreen_want_is_mutable_through_a_shared_ref() {
        let flag = ClientFullscreen(Cell::new(false));
        assert!(!flag.0.get());
        flag.0.set(true);
        assert!(flag.0.get());
        flag.0.set(false);
        assert!(!flag.0.get());
    }
}
