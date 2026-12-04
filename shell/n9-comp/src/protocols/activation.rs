use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};

use crate::state::N9State;

use super::foreign_toplevel;

impl XdgActivationHandler for N9State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // Smithay keeps the token until we remove it. A second request never reaches
        // this function; if it does, `remove_token` fails and the token is ignored.
        if !self.xdg_activation_state.remove_token(&token) {
            return;
        }
        // `token_data.surface` is the requester, not the target, and may be empty.
        let _ = token_data;
        if !surface.is_alive() {
            return;
        }
        // C29: скрытое предзапущенное окно показывает только оболочка, не само приложение.
        if crate::prelaunch::is_hidden(&surface) {
            return;
        }
        if !foreign_toplevel::activation_allowed(self, &surface) {
            return;
        }
        crate::shell::ftm_activate(self, &surface);
        foreign_toplevel::sync(self);
    }
}
