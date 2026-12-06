//! Seat, pointer/touch grabs, and the data-device.
//!
//! `SeatState::new_wl_seat` publishes `wl_seat`. `new_seat` does not.

mod events;
mod hotkeys;
mod im_v1;
mod libinput_filter;
mod tapmark;
mod touchscroll;
pub mod script;
mod text;

pub use events::process_input_event;
pub use events::paint_nav_hint;
pub(crate) use events::screen_went_dark;
pub(crate) use events::shell_home;
pub use libinput_filter::open_libinput;
pub use text::dismiss_input_method;
pub use text::toggle_input_method;
pub use text::im_popup_surfaces;

use smithay::{
    input::{
        Seat, SeatHandler, SeatState,
        dnd::{DnDGrab, DndGrabHandler, GrabType, Source},
        keyboard::{KeyboardHandle, XkbConfig},
        pointer::{CursorImageStatus, Focus},
        touch::TouchGrab,
    },
    reexports::wayland_server::{DisplayHandle, Resource, protocol::wl_surface::WlSurface},
    utils::{Logical, Point, Serial},
    wayland::{
        input_method::PopupSurface,
        pointer_constraints::PointerConstraintsHandler,
        selection::{
            SelectionHandler,
            data_device::{DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus},
        },
    },
};

use crate::state::N9State;

const REPEAT_DELAY_MS: i32 = 200;
const REPEAT_RATE_HZ: i32 = 25;

/// Input-method popups and whether a virtual keyboard replaced the seat map.
#[derive(Debug)]
pub struct InputHub {
    popups: Vec<PopupSurface>,
    /// Seat keymap was replaced by a virtual-keyboard keymap string.
    vk_keymap: bool,
    /// Last `wl_pointer` cursor request. Drawn only while [`Self::pointer_shown`].
    cursor: CursorImageStatus,
    /// Настоящая мышь двигалась после последнего касания. Касание прячет курсор,
    /// как в Plasma Mobile: телефон без мыши курсора не показывает никогда.
    pointer_shown: bool,
    /// `zwp_text_input_v3` is enabled. Cleared on disable, focus change, or dismiss.
    im_active: bool,
    /// Касания, опущенные при погашенной панели (`events::DarkTouch`).
    dark_touch: events::DarkTouch,
}

impl InputHub {
    pub fn new() -> Self {
        Self {
            popups: Vec::new(),
            vk_keymap: false,
            cursor: CursorImageStatus::default_named(),
            pointer_shown: false,
            im_active: false,
            dark_touch: events::DarkTouch::default(),
        }
    }
}

/// Что рисовать курсором.
#[derive(Clone, Debug, PartialEq)]
pub enum CursorDraw {
    /// Встроенная стрелка с остриём в точке.
    Arrow(Point<f64, Logical>),
    /// Поверхность клиента, левый верхний угол (позиция минус hotspot).
    Surface(WlSurface, Point<f64, Logical>),
}

/// Чистое решение: показ разрешён, запрос клиента, позиция, hotspot поверхности.
fn cursor_choice(
    shown: bool,
    status: &CursorImageStatus,
    pos: Point<f64, Logical>,
    hotspot: impl FnOnce(&WlSurface) -> Point<i32, Logical>,
) -> Option<CursorDraw> {
    if !shown {
        return None;
    }
    match status {
        CursorImageStatus::Hidden => None,
        CursorImageStatus::Named(_) => Some(CursorDraw::Arrow(pos)),
        CursorImageStatus::Surface(surface) if surface.is_alive() => {
            Some(CursorDraw::Surface(surface.clone(), pos - hotspot(surface).to_f64()))
        }
        CursorImageStatus::Surface(_) => Some(CursorDraw::Arrow(pos)),
    }
}

/// Курсор для текущего кадра.
pub fn cursor_draw(state: &N9State) -> Option<CursorDraw> {
    let pointer = state.seat.get_pointer()?;
    cursor_choice(
        state.input_hub.pointer_shown,
        &state.input_hub.cursor,
        pointer.current_location(),
        |surface| {
            smithay::wayland::compositor::with_states(surface, |states| {
                states
                    .data_map
                    .get::<smithay::input::pointer::CursorImageSurfaceData>()
                    .and_then(|data| data.lock().ok().map(|attrs| attrs.hotspot))
                    .unwrap_or_default()
            })
        },
    )
}

/// Мышь шевельнулась: курсор виден, кадр перерисовать.
pub(crate) fn pointer_used(state: &mut N9State) {
    state.input_hub.pointer_shown = true;
    state.needs_redraw = true;
}

/// Палец коснулся экрана: курсор прячется.
pub(crate) fn touch_used(state: &mut N9State) {
    if state.input_hub.pointer_shown {
        state.input_hub.pointer_shown = false;
        state.needs_redraw = true;
    }
}

pub fn init_seat(seat_state: &mut SeatState<N9State>, dh: &DisplayHandle) -> Seat<N9State> {
    let mut seat = seat_state.new_wl_seat(dh, "seat0");
    match seat.add_keyboard(xkb_config(), REPEAT_DELAY_MS, REPEAT_RATE_HZ) {
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(?err, "us,ru keymap with empty rules failed; retrying evdev");
            if let Err(err) = seat.add_keyboard(xkb_config_evdev(), REPEAT_DELAY_MS, REPEAT_RATE_HZ) {
                tracing::warn!(?err, "failed to add keyboard");
            }
        }
    }
    seat.add_touch();
    // wl_pointer stays. Qt, GTK, and Firefox miss scroll and sometimes crash without it.
    seat.add_pointer();
    im_v1::advertise(&seat, dh);
    seat
}

pub(crate) fn apply_configured_keymap(keyboard: &KeyboardHandle<N9State>, state: &mut N9State) {
    if keyboard.set_xkb_config(state, xkb_config()).is_err() {
        tracing::warn!("restoring us,ru keymap with empty rules failed; retrying evdev");
        if let Err(err) = keyboard.set_xkb_config(state, xkb_config_evdev()) {
            tracing::warn!(?err, "failed to restore seat keymap");
        }
    }
}

fn xkb_config() -> XkbConfig<'static> {
    XkbConfig {
        rules: "",
        model: "pc105",
        layout: "us,ru",
        variant: "",
        options: Some("grp:alt_shift_toggle".into()),
    }
}

fn xkb_config_evdev() -> XkbConfig<'static> {
    XkbConfig {
        rules: "evdev",
        ..xkb_config()
    }
}

impl SeatHandler for N9State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|surface| dh.get_client(surface.id()).ok());
        set_data_device_focus(dh, seat, client);
        // Keyboard enter/leave already deactivated input-method v2 inside smithay.
        self.input_hub.im_active = false;
        im_v1::on_keyboard_focus_changed(self);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
            self.input_hub.cursor = image;
        if self.input_hub.pointer_shown {
            self.needs_redraw = true;
        }
    }

    fn touch_down_grab(
        &mut self,
        start_data: smithay::input::touch::GrabStartData<Self>,
    ) -> impl TouchGrab<Self> {
        // Stock TouchDownGrab pins every later finger to the first focus.
        events::PerFingerDownGrab::new(start_data)
    }
}

impl PointerConstraintsHandler for N9State {}

impl SelectionHandler for N9State {
    type SelectionUserData = ();
}

impl DataDeviceHandler for N9State {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl DndGrabHandler for N9State {}

impl WaylandDndGrabHandler for N9State {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        _icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        match type_ {
            GrabType::Pointer => {
                let Some(pointer) = seat.get_pointer() else {
                    source.cancel();
                    return;
                };
                let Some(start_data) = pointer.grab_start_data() else {
                    source.cancel();
                    return;
                };
                let grab = DnDGrab::new_pointer(&self.display_handle, start_data, source, seat);
                pointer.set_grab(self, grab, serial, Focus::Keep);
            }
            GrabType::Touch => {
                let Some(touch) = seat.get_touch() else {
                    source.cancel();
                    return;
                };
                let Some(start_data) = touch.grab_start_data() else {
                    source.cancel();
                    return;
                };
                let grab = DnDGrab::new_touch(&self.display_handle, start_data, source, seat);
                touch.set_grab(self, grab, serial);
            }
        }
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    use smithay::input::pointer::CursorIcon;

    fn p(x: f64, y: f64) -> Point<f64, Logical> {
        Point::from((x, y))
    }

    #[test]
    fn hidden_until_mouse_moves() {
        let named = CursorImageStatus::Named(CursorIcon::Default);
        assert_eq!(cursor_choice(false, &named, p(5.0, 6.0), |_| Point::default()), None);
        assert_eq!(
            cursor_choice(true, &named, p(5.0, 6.0), |_| Point::default()),
            Some(CursorDraw::Arrow(p(5.0, 6.0)))
        );
    }

    #[test]
    fn client_hidden_cursor_is_respected() {
        assert_eq!(
            cursor_choice(true, &CursorImageStatus::Hidden, p(1.0, 1.0), |_| Point::default()),
            None
        );
    }

    #[test]
    fn default_status_before_any_request_shows_arrow() {
        // Курсор над рабочим столом/оболочкой: клиент ничего не просил.
        let status = CursorImageStatus::default_named();
        assert!(matches!(
            cursor_choice(true, &status, p(0.0, 0.0), |_| Point::default()),
            Some(CursorDraw::Arrow(_))
        ));
    }
}
