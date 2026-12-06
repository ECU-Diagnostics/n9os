use smithay::reexports::wayland_protocols_wlr::output_power_management::v1::server::{
    zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
    zwlr_output_power_v1::{self, Mode, ZwlrOutputPowerV1},
};
use smithay::reexports::wayland_server::{
    backend::ClientId, Client, DataInit, DisplayHandle, New, Resource, WEnum,
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::N9State;

const MANAGER_VERSION: u32 = 1;

#[derive(Debug, Default)]
pub(super) struct PowerGlobal;

#[derive(Debug)]
struct PowerData {
    ours: bool,
}

#[derive(Debug)]
pub(super) struct PowerObject {
    obj: ZwlrOutputPowerV1,
}

pub(super) fn create_global(dh: &DisplayHandle) {
    let _ = dh.create_global::<N9State, ZwlrOutputPowerManagerV1, PowerGlobal>(
        MANAGER_VERSION,
        PowerGlobal,
    );
}

pub fn request_dpms(state: &mut N9State, on: bool) {
    if state.dpms_on && !on {
        // Пальцы на экране в момент гашения: отменить у клиентов, дальше касания режет ввод.
        crate::input::screen_went_dark(state);
    }
    state.dpms_on = on;
    // Погашенная панель ингибитор простоя не держит; включённая — снова по видимости.
    super::idle_sync(state);
    crate::backend::apply_dpms(state);
    if on {
        state.needs_redraw = true;
    }
    broadcast_mode(state);
}

fn broadcast_mode(state: &mut N9State) {
    let mode = if state.dpms_on { Mode::On } else { Mode::Off };
    state.protocols_extra.power_objects.retain(|power| {
        if power.obj.is_alive() {
            power.obj.mode(mode);
            true
        } else {
            false
        }
    });
}

fn current_mode(state: &N9State) -> Mode {
    if state.dpms_on {
        Mode::On
    } else {
        Mode::Off
    }
}

impl GlobalDispatch2<ZwlrOutputPowerManagerV1, N9State> for PowerGlobal {
    fn bind(
        &self,
        _state: &mut N9State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputPowerManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        data_init.init(resource, PowerGlobal);
    }
}

impl Dispatch2<ZwlrOutputPowerManagerV1, N9State> for PowerGlobal {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        _manager: &ZwlrOutputPowerManagerV1,
        request: zwlr_output_power_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } => {
                let ours = state.output.owns(&output);
                let power = data_init.init(id, PowerData { ours });
                if !ours {
                    power.failed();
                    return;
                }
                power.mode(current_mode(state));
                state
                    .protocols_extra
                    .power_objects
                    .push(PowerObject { obj: power });
            }
            zwlr_output_power_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch2<ZwlrOutputPowerV1, N9State> for PowerData {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        resource: &ZwlrOutputPowerV1,
        request: zwlr_output_power_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_output_power_v1::Request::SetMode { mode } => {
                if !self.ours {
                    return;
                }
                match mode {
                    WEnum::Value(Mode::On) => request_dpms(state, true),
                    WEnum::Value(Mode::Off) => request_dpms(state, false),
                    WEnum::Value(_) | WEnum::Unknown(_) => {
                        resource.post_error(
                            zwlr_output_power_v1::Error::InvalidMode,
                            "unknown power mode",
                        );
                    }
                }
            }
            zwlr_output_power_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut N9State, _client: ClientId, resource: &ZwlrOutputPowerV1) {
        state
            .protocols_extra
            .power_objects
            .retain(|power| power.obj != *resource);
    }
}
