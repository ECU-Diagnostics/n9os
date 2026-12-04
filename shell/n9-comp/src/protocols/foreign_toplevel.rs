use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_protocols_wlr::foreign_toplevel::v1::server::{
    zwlr_foreign_toplevel_handle_v1::{self, State, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    backend::ClientId, Client, DataInit, DisplayHandle, New, Resource,
};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{ToplevelCachedState, XdgToplevelSurfaceData};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::shell::FtmWindow;
use crate::state::N9State;

const MANAGER_VERSION: u32 = 3;

#[derive(Debug, Default)]
struct FtmGlobal;

#[derive(Debug)]
struct HandleData {
    surface: WlSurface,
}

#[derive(Debug)]
pub(super) struct ManagerEntry {
    manager: ZwlrForeignToplevelManagerV1,
    stopped: bool,
}

/// Parent event already sent for this handle. v1/v2 handles stay `Unsent`.
#[derive(Debug)]
enum SentParent {
    Unsent,
    Null,
    Surface(WlSurface),
}

#[derive(Debug)]
struct HandleInst {
    handle: ZwlrForeignToplevelHandleV1,
    output_entered: bool,
    sent_parent: SentParent,
}

#[derive(Debug)]
pub(super) struct ToplevelRec {
    surface: WlSurface,
    handles: Vec<HandleInst>,
    title: String,
    app_id: String,
    activated: bool,
    minimized: bool,
    /// From the committed xdg state. `true` only when that state could not be read.
    maximized: bool,
    fullscreen: bool,
    parent: Option<WlSurface>,
}

struct XdgLayout {
    maximized: bool,
    fullscreen: bool,
    parent: Option<WlSurface>,
}

impl XdgLayout {
    fn unknown() -> Self {
        Self {
            maximized: true,
            fullscreen: false,
            parent: None,
        }
    }
}

impl ToplevelRec {
    fn from_window(win: &FtmWindow) -> Self {
        let xdg = xdg_layout(&win.surface);
        Self {
            surface: win.surface.clone(),
            handles: Vec::new(),
            title: win.title.clone(),
            app_id: win.app_id.clone(),
            activated: win.activated,
            minimized: win.minimized,
            maximized: xdg.maximized,
            fullscreen: xdg.fullscreen,
            parent: xdg.parent,
        }
    }
}

pub(super) fn create_global(dh: &DisplayHandle) {
    let _ = dh.create_global::<N9State, ZwlrForeignToplevelManagerV1, FtmGlobal>(
        MANAGER_VERSION,
        FtmGlobal,
    );
}

/// Locked session: only `n9-callui` and `n9-alarm` may be raised. The surface is not touched if it is dead.
pub(super) fn activation_allowed(state: &N9State, surface: &WlSurface) -> bool {
    if !super::is_locked(state) {
        return true;
    }
    if !surface.is_alive() {
        return false;
    }
    crate::shell::ftm_windows(state)
        .iter()
        .any(|win| &win.surface == surface && crate::shell::lock_allowed_window(&win.surface, &win.app_id))
}

pub(super) fn sync(state: &mut N9State) {
    let windows = crate::shell::ftm_windows(state);
    let output = state.output.clone();
    let dh = state.display_handle.clone();
    let managers: Vec<(ZwlrForeignToplevelManagerV1, bool)> = state
        .protocols_extra
        .ftm_managers
        .iter()
        .filter(|entry| entry.manager.is_alive())
        .map(|entry| (entry.manager.clone(), entry.stopped))
        .collect();
    state
        .protocols_extra
        .ftm_managers
        .retain(|entry| entry.manager.is_alive());

    let live: Vec<WlSurface> = windows.iter().map(|win| win.surface.clone()).collect();
    state.protocols_extra.toplevels.retain(|rec| {
        let still = rec.surface.is_alive() && live.iter().any(|surface| surface == &rec.surface);
        if !still {
            close_handles(rec);
        }
        still
    });

    for win in &windows {
        let idx = if let Some(idx) = state
            .protocols_extra
            .toplevels
            .iter()
            .position(|rec| rec.surface == win.surface)
        {
            idx
        } else {
            state
                .protocols_extra
                .toplevels
                .push(ToplevelRec::from_window(win));
            state.protocols_extra.toplevels.len() - 1
        };
        apply_window(&mut state.protocols_extra.toplevels[idx], win, &output);
        announce_missing(
            &mut state.protocols_extra.toplevels[idx],
            &managers,
            &dh,
            &output,
        );
    }
    publish_parents(&mut state.protocols_extra.toplevels);
    super::ext_toplevel::sync(state, &windows);
}

fn close_handles(rec: &ToplevelRec) {
    for inst in &rec.handles {
        if inst.handle.is_alive() {
            inst.handle.closed();
        }
    }
}

fn apply_window(rec: &mut ToplevelRec, win: &FtmWindow, output: &Output) {
    rec.handles.retain(|inst| inst.handle.is_alive());
    let xdg = xdg_layout(&rec.surface);
    let title_changed = rec.title != win.title;
    let app_changed = rec.app_id != win.app_id;
    let state_changed = rec.activated != win.activated
        || rec.minimized != win.minimized
        || rec.maximized != xdg.maximized
        || rec.fullscreen != xdg.fullscreen;
    if title_changed {
        rec.title.clone_from(&win.title);
    }
    if app_changed {
        rec.app_id.clone_from(&win.app_id);
    }
    rec.activated = win.activated;
    rec.minimized = win.minimized;
    rec.maximized = xdg.maximized;
    rec.fullscreen = xdg.fullscreen;
    rec.parent = xdg.parent;
    let activated = rec.activated;
    let minimized = rec.minimized;
    let maximized = rec.maximized;
    let fullscreen = rec.fullscreen;

    for inst in &mut rec.handles {
        let mut changed = false;
        if title_changed {
            inst.handle.title(win.title.clone());
            changed = true;
        }
        if app_changed {
            inst.handle.app_id(win.app_id.clone());
            changed = true;
        }
        if !inst.output_entered && enter_output(&inst.handle, output) {
            inst.output_entered = true;
            changed = true;
        }
        if state_changed {
            inst.handle.state(state_bytes(
                inst.handle.version(),
                activated,
                minimized,
                maximized,
                fullscreen,
            ));
            changed = true;
        }
        if changed {
            inst.handle.done();
        }
    }
}

fn announce_missing(
    rec: &mut ToplevelRec,
    managers: &[(ZwlrForeignToplevelManagerV1, bool)],
    dh: &DisplayHandle,
    output: &Output,
) {
    for (manager, stopped) in managers {
        if *stopped || !manager.is_alive() {
            continue;
        }
        if rec
            .handles
            .iter()
            .any(|inst| inst.handle.is_alive() && same_client(&inst.handle, manager))
        {
            continue;
        }
        if let Some(inst) = spawn_handle(dh, manager, output, rec) {
            rec.handles.push(inst);
        }
    }
}

fn spawn_handle(
    dh: &DisplayHandle,
    manager: &ZwlrForeignToplevelManagerV1,
    output: &Output,
    rec: &ToplevelRec,
) -> Option<HandleInst> {
    let client = manager.client()?;
    let handle = client
        .create_resource::<ZwlrForeignToplevelHandleV1, _, N9State>(
            dh,
            manager.version(),
            HandleData {
                surface: rec.surface.clone(),
            },
        )
        .ok()?;
    manager.toplevel(&handle);
    handle.title(rec.title.clone());
    handle.app_id(rec.app_id.clone());
    let output_entered = enter_output(&handle, output);
    handle.state(state_bytes(
        handle.version(),
        rec.activated,
        rec.minimized,
        rec.maximized,
        rec.fullscreen,
    ));
    handle.done();
    Some(HandleInst {
        handle,
        output_entered,
        sent_parent: SentParent::Unsent,
    })
}

fn enter_output(handle: &ZwlrForeignToplevelHandleV1, output: &Output) -> bool {
    let Some(client) = handle.client() else {
        return false;
    };
    // Collect first: `client_outputs` holds the output lock for the iterator's lifetime.
    let proxies: Vec<WlOutput> = output.client_outputs(&client).collect();
    if proxies.is_empty() {
        return false;
    }
    for proxy in &proxies {
        handle.output_enter(proxy);
    }
    true
}

fn same_client(a: &impl Resource, b: &impl Resource) -> bool {
    matches!((a.client(), b.client()), (Some(left), Some(right)) if left == right)
}

/// Committed xdg toplevel flags. Fullscreen stays false until `State::Fullscreen` is committed.
fn xdg_layout(surface: &WlSurface) -> XdgLayout {
    if !surface.is_alive() {
        return XdgLayout::unknown();
    }
    with_states(surface, |states| {
        let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() else {
            return XdgLayout::unknown();
        };
        let parent = match data.lock() {
            Ok(role) => role.parent.clone().filter(|parent| parent.is_alive()),
            Err(_) => return XdgLayout::unknown(),
        };
        let mut cached = states.cached_state.get::<ToplevelCachedState>();
        let Some(configure) = cached.current().last_acked.as_ref() else {
            return XdgLayout {
                maximized: true,
                fullscreen: false,
                parent,
            };
        };
        XdgLayout {
            maximized: configure
                .state
                .states
                .contains(xdg_toplevel::State::Maximized),
            fullscreen: configure
                .state
                .states
                .contains(xdg_toplevel::State::Fullscreen),
            parent,
        }
    })
}

fn state_bytes(
    version: u32,
    activated: bool,
    minimized: bool,
    maximized: bool,
    fullscreen: bool,
) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(16);
    if maximized {
        push_state(&mut bytes, State::Maximized);
    }
    // Fullscreen was added in foreign-toplevel v2.
    if fullscreen && version >= 2 {
        push_state(&mut bytes, State::Fullscreen);
    }
    if activated {
        push_state(&mut bytes, State::Activated);
    }
    if minimized {
        push_state(&mut bytes, State::Minimized);
    }
    bytes
}

fn push_state(bytes: &mut Vec<u8>, state: State) {
    bytes.extend_from_slice(&(state as u32).to_ne_bytes());
}

enum WantedParent {
    None,
    /// xdg parent is set, but this client has no handle for it yet.
    Pending,
    Handle(WlSurface, ZwlrForeignToplevelHandleV1),
}

enum ParentUpdate {
    Set {
        child: usize,
        slot: usize,
        parent_surface: WlSurface,
        parent_handle: ZwlrForeignToplevelHandleV1,
    },
    Clear {
        child: usize,
        slot: usize,
    },
}

fn publish_parents(toplevels: &mut [ToplevelRec]) {
    let updates = collect_parent_updates(toplevels);
    for update in updates {
        match update {
            ParentUpdate::Set {
                child,
                slot,
                parent_surface,
                parent_handle,
            } => {
                let inst = &mut toplevels[child].handles[slot];
                if inst.handle.is_alive() && inst.handle.version() >= 3 {
                    inst.handle.parent(Some(&parent_handle));
                    inst.handle.done();
                    inst.sent_parent = SentParent::Surface(parent_surface);
                }
            }
            ParentUpdate::Clear { child, slot } => {
                let inst = &mut toplevels[child].handles[slot];
                if inst.handle.is_alive() && inst.handle.version() >= 3 {
                    inst.handle.parent(None);
                    inst.handle.done();
                    inst.sent_parent = SentParent::Null;
                }
            }
        }
    }
}

fn collect_parent_updates(toplevels: &[ToplevelRec]) -> Vec<ParentUpdate> {
    let mut updates = Vec::new();
    for (child_idx, rec) in toplevels.iter().enumerate() {
        for (slot_idx, inst) in rec.handles.iter().enumerate() {
            if !inst.handle.is_alive() || inst.handle.version() < 3 {
                continue;
            }
            match (&inst.sent_parent, wanted_parent(toplevels, rec, inst)) {
                (_, WantedParent::Pending) => {}
                (SentParent::Surface(prev), WantedParent::Handle(ref surface, _))
                    if prev == surface => {}
                (_, WantedParent::Handle(surface, handle)) => {
                    updates.push(ParentUpdate::Set {
                        child: child_idx,
                        slot: slot_idx,
                        parent_surface: surface,
                        parent_handle: handle,
                    });
                }
                (SentParent::Surface(_), WantedParent::None) => {
                    updates.push(ParentUpdate::Clear {
                        child: child_idx,
                        slot: slot_idx,
                    });
                }
                (SentParent::Unsent | SentParent::Null, WantedParent::None) => {}
            }
        }
    }
    updates
}

fn wanted_parent(toplevels: &[ToplevelRec], rec: &ToplevelRec, inst: &HandleInst) -> WantedParent {
    let Some(parent_surface) = rec.parent.as_ref() else {
        return WantedParent::None;
    };
    if !parent_surface.is_alive() {
        return WantedParent::None;
    }
    let Some(parent_rec) = toplevels
        .iter()
        .find(|parent| &parent.surface == parent_surface)
    else {
        return WantedParent::Pending;
    };
    let Some(parent_inst) = parent_rec.handles.iter().find(|parent| {
        parent.handle.is_alive() && same_client(&parent.handle, &inst.handle)
    }) else {
        return WantedParent::Pending;
    };
    WantedParent::Handle(parent_surface.clone(), parent_inst.handle.clone())
}

impl GlobalDispatch2<ZwlrForeignToplevelManagerV1, N9State> for FtmGlobal {
    fn bind(
        &self,
        state: &mut N9State,
        dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        let manager = data_init.init(resource, FtmGlobal);
        let output = state.output.clone();
        let windows = crate::shell::ftm_windows(state);
        for win in &windows {
            let rec = ToplevelRec::from_window(win);
            if let Some(inst) = spawn_handle(dh, &manager, &output, &rec) {
                if let Some(existing) = state
                    .protocols_extra
                    .toplevels
                    .iter_mut()
                    .find(|slot| slot.surface == win.surface)
                {
                    existing.title.clone_from(&rec.title);
                    existing.app_id.clone_from(&rec.app_id);
                    existing.activated = rec.activated;
                    existing.minimized = rec.minimized;
                    existing.maximized = rec.maximized;
                    existing.fullscreen = rec.fullscreen;
                    existing.parent.clone_from(&rec.parent);
                    existing.handles.push(inst);
                } else {
                    let mut stored = rec;
                    stored.handles.push(inst);
                    state.protocols_extra.toplevels.push(stored);
                }
            }
        }
        publish_parents(&mut state.protocols_extra.toplevels);
        state.protocols_extra.ftm_managers.push(ManagerEntry {
            manager,
            stopped: false,
        });
    }
}

impl Dispatch2<ZwlrForeignToplevelManagerV1, N9State> for FtmGlobal {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        manager: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_foreign_toplevel_manager_v1::Request::Stop => {
                if let Some(entry) = state
                    .protocols_extra
                    .ftm_managers
                    .iter_mut()
                    .find(|entry| entry.manager == *manager)
                {
                    entry.stopped = true;
                }
                manager.finished();
            }
            _ => {}
        }
    }

    fn destroyed(
        &self,
        state: &mut N9State,
        _client: ClientId,
        resource: &ZwlrForeignToplevelManagerV1,
    ) {
        state
            .protocols_extra
            .ftm_managers
            .retain(|entry| entry.manager != *resource);
    }
}

impl Dispatch2<ZwlrForeignToplevelHandleV1, N9State> for HandleData {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        resource: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_foreign_toplevel_handle_v1::Request::Activate { seat: _ } => {
                if !activation_allowed(state, &self.surface) {
                    return;
                }
                crate::shell::ftm_activate(state, &self.surface);
                sync(state);
            }
            zwlr_foreign_toplevel_handle_v1::Request::SetMinimized => {
                crate::shell::ftm_minimize(state, &self.surface);
                sync(state);
            }
            zwlr_foreign_toplevel_handle_v1::Request::UnsetMinimized => {
                // Shell has no unminimize entry point; raising the window clears the minimized flag.
                // Same lock rule as activate: this request raises the window.
                if !activation_allowed(state, &self.surface) {
                    return;
                }
                crate::shell::ftm_activate(state, &self.surface);
                sync(state);
            }
            zwlr_foreign_toplevel_handle_v1::Request::Close => {
                crate::shell::ftm_close(state, &self.surface);
                sync(state);
            }
            zwlr_foreign_toplevel_handle_v1::Request::SetMaximized
            | zwlr_foreign_toplevel_handle_v1::Request::UnsetMaximized
            | zwlr_foreign_toplevel_handle_v1::Request::SetFullscreen { .. }
            | zwlr_foreign_toplevel_handle_v1::Request::UnsetFullscreen => {
                // Shell exposes no maximize/fullscreen setter. The handle mirrors committed xdg state.
                sync(state);
            }
            zwlr_foreign_toplevel_handle_v1::Request::SetRectangle {
                surface: _,
                x: _,
                y: _,
                width,
                height,
            } => {
                if width < 0 || height < 0 {
                    resource.post_error(
                        zwlr_foreign_toplevel_handle_v1::Error::InvalidRectangle,
                        "rectangle width and height must be non-negative",
                    );
                }
            }
            zwlr_foreign_toplevel_handle_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(
        &self,
        state: &mut N9State,
        _client: ClientId,
        resource: &ZwlrForeignToplevelHandleV1,
    ) {
        for rec in &mut state.protocols_extra.toplevels {
            rec.handles.retain(|inst| inst.handle != *resource);
        }
    }
}
