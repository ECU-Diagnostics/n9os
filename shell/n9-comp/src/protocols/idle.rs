//! ext-idle-notify plus zwp_idle_inhibit_manager_v1 (caffeine).
//!
//! The inhibit global is not created until [`init`] runs. The lead inserts
//! `idle::init(dh)` in `ProtocolExtra::new`. While at least one inhibitor is
//! alive, a 1 s calloop timer calls [`crate::protocols::notify_activity`] and
//! `IdleNotifierState::set_is_inhibited(true)` so a timeout shorter than the
//! tick cannot emit `idled`. The timer is removed when the list is empty.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::wayland_protocols::wp::idle_inhibit::zv1::server::{
    zwp_idle_inhibit_manager_v1::{self, ZwpIdleInhibitManagerV1},
    zwp_idle_inhibitor_v1::{self, ZwpIdleInhibitorV1},
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    backend::ClientId, Client, DataInit, DisplayHandle, New, Resource,
};
use smithay::wayland::compositor;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::N9State;

const MANAGER_VERSION: u32 = 1;

#[derive(Debug, Default)]
struct InhibitGlobal;

#[derive(Debug, Default)]
struct InhibitorData;

struct Inhibitor {
    obj: ZwpIdleInhibitorV1,
    surface: WlSurface,
}

struct InhibitStore {
    inhibitors: Vec<Inhibitor>,
    timer: Option<RegistrationToken>,
}

static INHIBIT: Mutex<InhibitStore> = Mutex::new(InhibitStore {
    inhibitors: Vec::new(),
    timer: None,
});

static GLOBAL_UP: AtomicBool = AtomicBool::new(false);

fn lock() -> std::sync::MutexGuard<'static, InhibitStore> {
    INHIBIT.lock().unwrap_or_else(|err| err.into_inner())
}

impl IdleNotifierHandler for N9State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

pub fn notify_activity(state: &mut N9State) {
    state.idle_notifier_state.notify_activity(&state.seat);
}

/// Advertise `zwp_idle_inhibit_manager_v1` v1. Idempotent.
pub fn init(dh: &DisplayHandle) {
    init_inhibit(dh);
}

/// Same as [`init`]. Idempotent.
pub fn init_inhibit(dh: &DisplayHandle) {
    if GLOBAL_UP.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = dh.create_global::<N9State, ZwpIdleInhibitManagerV1, InhibitGlobal>(
        MANAGER_VERSION,
        InhibitGlobal,
    );
}

impl GlobalDispatch2<ZwpIdleInhibitManagerV1, N9State> for InhibitGlobal {
    fn bind(
        &self,
        _state: &mut N9State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpIdleInhibitManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        data_init.init(resource, InhibitGlobal);
    }
}

impl Dispatch2<ZwpIdleInhibitManagerV1, N9State> for InhibitGlobal {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        _manager: &ZwpIdleInhibitManagerV1,
        request: zwp_idle_inhibit_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwp_idle_inhibit_manager_v1::Request::CreateInhibitor { id, surface } => {
                let obj = data_init.init(id, InhibitorData);
                lock().inhibitors.push(Inhibitor {
                    obj,
                    surface: surface.clone(),
                });
                compositor::add_destruction_hook::<N9State, _>(&surface, |state, dead| {
                    remove_surface(state, dead);
                });
                refresh(state, false);
                crate::protocols::notify_activity(state);
            }
            zwp_idle_inhibit_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch2<ZwpIdleInhibitorV1, N9State> for InhibitorData {
    fn request(
        &self,
        _state: &mut N9State,
        _client: &Client,
        _resource: &ZwpIdleInhibitorV1,
        request: zwp_idle_inhibitor_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwp_idle_inhibitor_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut N9State, _client: ClientId, resource: &ZwpIdleInhibitorV1) {
        lock().inhibitors.retain(|inh| inh.obj != *resource);
        refresh(state, false);
    }
}

fn remove_surface(state: &mut N9State, surface: &WlSurface) {
    lock().inhibitors.retain(|inh| inh.surface != *surface);
    refresh(state, false);
}

/// Returns whether any inhibitor is still alive.
fn refresh(state: &mut N9State, from_timer: bool) -> bool {
    let active = {
        let mut guard = lock();
        guard
            .inhibitors
            .retain(|inh| inh.obj.is_alive() && inh.surface.is_alive());
        !guard.inhibitors.is_empty()
    };
    state.idle_notifier_state.set_is_inhibited(active);
    if active {
        arm_timer(state);
    } else {
        disarm_timer(state, from_timer);
    }
    active
}

fn arm_timer(state: &mut N9State) {
    {
        let guard = lock();
        if guard.timer.is_some() || guard.inhibitors.is_empty() {
            return;
        }
    }
    let inserted = state.loop_handle.insert_source(
        Timer::from_duration(Duration::from_secs(1)),
        |_deadline, _meta, state| {
            let active = refresh(state, true);
            if !active {
                TimeoutAction::Drop
            } else {
                crate::protocols::notify_activity(state);
                TimeoutAction::ToDuration(Duration::from_secs(1))
            }
        },
    );
    match inserted {
        Ok(token) => {
            let mut guard = lock();
            if guard.inhibitors.is_empty() || guard.timer.is_some() {
                drop(guard);
                state.loop_handle.remove(token);
            } else {
                guard.timer = Some(token);
            }
        }
        Err(err) => tracing::warn!("idle-inhibit timer: {err:?}"),
    }
}

fn disarm_timer(state: &mut N9State, from_timer: bool) {
    let token = lock().timer.take();
    // The firing callback must Drop itself. Removing it here is not allowed.
    if from_timer {
        return;
    }
    if let Some(token) = token {
        state.loop_handle.remove(token);
    }
}
