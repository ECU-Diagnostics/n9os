use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Size};
use smithay::wayland::compositor::get_role;
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};
use smithay::wayland::shell::xdg::XDG_TOPLEVEL_ROLE;

use crate::state::N9State;

use super::output_logical_size;

impl SessionLockHandler for N9State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // Flag is set before any lock surface exists. A second locker must not
        // clear it: dropping `confirmation` answers that client with `finished`.
        if !may_take_lock(self.protocols_extra.locked, self.protocols_extra.lock_owner.as_ref().map(|o| o.is_alive())) {
            self.needs_redraw = true;
            return;
        }
        // Экран уже заперт (владелец умер): перехватить замок может только настоящий n9-lock.
        if self.protocols_extra.locked {
            let exe = confirmation
                .ext_session_lock()
                .client()
                .and_then(|c| crate::shell::lock_auth::client_exe(&c, &self.display_handle));
            if !crate::shell::lock_auth::locker_decide(exe.as_deref()) {
                tracing::warn!(exe = exe.as_deref().unwrap_or("?"), "session lock: перехват чужим клиентом отклонён");
                self.needs_redraw = true;
                return;
            }
        }
        // Прежний владелец умер, не разблокировав: сессия остаётся заперта, но новый клиент n9-lock
        // обязан получить `locked`, иначе после падения экран навсегда чёрный без PIN-пада.
        self.protocols_extra.lock_owner = Some(confirmation.ext_session_lock().clone());
        self.protocols_extra.lock_surface = None;
        confirmation.lock();
        self.protocols_extra.locked = true;
        // «Задачи» не переживают блокировку: окна возвращаются в обычный стек.
        crate::shell::overview_abort(self);
        self.needs_redraw = true;
    }

    fn unlock(&mut self) {
        self.protocols_extra.locked = false;
        self.protocols_extra.lock_surface = None;
        self.protocols_extra.lock_owner = None;
        self.needs_redraw = true;
    }

    fn new_surface(&mut self, surface: LockSurface, _output: WlOutput) {
        // An xdg toplevel, including n9-callui, keeps its own configure.
        // ext-session-lock already rejects a surface that has a role; do not
        // adopt one here if it still shows up.
        let wl = surface.wl_surface();
        if get_role(wl) == Some(XDG_TOPLEVEL_ROLE) || is_tracked_window(self, wl) {
            return;
        }
        // `LockSurfaceState::size` is logical. GetLockSurface calls `send_configure`
        // again after this returns; that send is a no-op once pending is consumed.
        let logical = output_logical_size(&self.output);
        let width = u32::try_from(logical.w).unwrap_or(0);
        let height = u32::try_from(logical.h).unwrap_or(0);
        surface.with_pending_state(|pending| {
            pending.size = Some(Size::<u32, Logical>::from((width, height)));
        });
        surface.send_configure();
        self.protocols_extra.lock_surface = Some(surface);
        self.protocols_extra.locked = true;
        self.needs_redraw = true;
    }
}

/// Можно ли принять новый запрос lock. `owner_alive`: `None` — владельца нет (флаг выставлен вручную),
/// `Some(false)` — клиент замка умер без unlock. Живой владелец замок не отдаёт.
pub(crate) fn may_take_lock(locked: bool, owner_alive: Option<bool>) -> bool {
    !locked || owner_alive == Some(false)
}

fn is_tracked_window(state: &N9State, surface: &WlSurface) -> bool {
    crate::shell::ftm_windows(state)
        .iter()
        .any(|win| &win.surface == surface)
}

pub fn is_locked(state: &N9State) -> bool {
    state.protocols_extra.locked
}

/// Тестам: флаг блокировки без клиента n9-lock.
#[cfg(test)]
pub(crate) fn set_locked_for_test(state: &mut N9State, locked: bool) {
    state.protocols_extra.locked = locked;
}

pub fn lock_wl_surface(state: &N9State) -> Option<WlSurface> {
    let surface = state.protocols_extra.lock_surface.as_ref()?;
    if surface.alive() {
        Some(surface.wl_surface().clone())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::may_take_lock;

    #[test]
    fn unlocked_session_accepts_lock() {
        assert!(may_take_lock(false, None));
    }

    #[test]
    fn live_owner_keeps_the_lock() {
        assert!(!may_take_lock(true, Some(true)));
        assert!(!may_take_lock(true, None));
    }

    #[test]
    fn dead_owner_lets_respawned_client_take_over() {
        assert!(may_take_lock(true, Some(false)));
    }
}
