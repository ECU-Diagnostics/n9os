//! Session lock, idle, activation, and the three wlr globals smithay does not ship.

mod activation;
mod ext_toplevel;
mod foreign_toplevel;
pub mod gamma;
mod idle;
mod image_copy;
mod output_power;
mod screencopy;
mod session_lock;

pub use idle::notify_activity;
pub use idle::sync as idle_sync;
pub use screencopy::{screencopy_finish, screencopy_wants_frame};
pub use session_lock::{is_locked, lock_wl_surface};
#[cfg(test)]
pub(crate) use session_lock::set_locked_for_test;
#[cfg(test)]
pub(crate) use output_power::request_dpms;

use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::utils::{Logical, Physical, Size};
use smithay::wayland::session_lock::LockSurface;

use crate::state::N9State;

/// Bookkeeping for the protocols this module owns.
///
/// Smithay's session-lock, idle-notify, and xdg-activation state live on [`N9State`].
/// This struct only tracks the lock flag, the lock surface, and the three custom globals.
pub struct ProtocolExtra {
    locked: bool,
    lock_surface: Option<LockSurface>,
    /// Клиент, взявший блокировку. Умер без unlock — другой клиент n9-lock может перехватить замок.
    lock_owner: Option<smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1>,
    ftm_managers: Vec<foreign_toplevel::ManagerEntry>,
    toplevels: Vec<foreign_toplevel::ToplevelRec>,
    power_objects: Vec<output_power::PowerObject>,
    captures: Vec<screencopy::Capture>,
    ext: ext_toplevel::ExtToplevels,
}

impl ProtocolExtra {
    /// Advertise zwlr foreign-toplevel v3, output-power v1, and screencopy v3.
    pub fn new(dh: &DisplayHandle) -> Self {
        foreign_toplevel::create_global(dh);
        output_power::create_global(dh);
        screencopy::create_global(dh);
        gamma::init(dh);
        idle::init(dh);
        image_copy::create_global(dh);
        Self {
            locked: false,
            lock_surface: None,
            lock_owner: None,
            ftm_managers: Vec::new(),
            toplevels: Vec::new(),
            power_objects: Vec::new(),
            captures: Vec::new(),
            ext: ext_toplevel::ExtToplevels::new(dh),
        }
    }
}

/// Re-read `shell::ftm_windows` and push title, app_id, and state to foreign-toplevel clients.
pub fn on_commit(state: &mut N9State, surface: &WlSurface) {
    let _ = surface;
    foreign_toplevel::sync(state);
}

/// Push the current window list to foreign-toplevel clients (after the shell
/// changed minimized/activated state on its own, e.g. leaving Recents).
pub fn sync_toplevels(state: &mut N9State) {
    foreign_toplevel::sync(state);
}

/// `output::Scale` does not implement `Into<utils::Scale>`; use the fractional factor.
pub(super) fn output_scale(output: &Output) -> f64 {
    let scale = output.current_scale().fractional_scale();
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

pub(super) fn output_physical_size(output: &Output) -> Size<i32, Physical> {
    output
        .current_mode()
        .map(|mode| mode.size)
        .unwrap_or(Size::from(crate::output::panel_size()))
}

pub(super) fn output_logical_size(output: &Output) -> Size<i32, Logical> {
    output_physical_size(output)
        .to_f64()
        .to_logical(output_scale(output))
        .to_i32_round()
}
