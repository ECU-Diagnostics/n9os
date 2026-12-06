//! Libinput and winit events, plus the virtual keyboard and edge gestures.
//!
//! Smithay `Keycode` values are evdev codes plus 8. Volume, power, sleep and
//! wake from a physical keyboard are dropped before `KeyboardHandle::input`.
//! Virtual-keyboard events use the same forward path and are not filtered.
//!
//! Android-style navigation is decided here, before the client keeps the
//! stream. The first down is already delivered by `DefaultGrab`. Past the
//! slop, `TouchInnerHandle::cancel` sends `wl_touch.cancel`.
//!
//! Winit does not emit `TouchFrame`. A frame is forwarded only when the backend
//! emits one. Libinput does. Inventing a frame after every touch makes the
//! following real frame hit smithay's "frame without prior events" warning.

use std::sync::Mutex;

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent, GestureEndEvent,
        GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputBackend, InputEvent, KeyState, Keycode,
        KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent, TouchEvent,
    },
    desktop::layer_map_for_output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    input::{
        keyboard::{FilterResult, KeyboardSource},
        pointer::{
            AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
            GesturePinchEndEvent, GesturePinchUpdateEvent as PointerPinchUpdate, GestureSwipeBeginEvent,
            GestureSwipeEndEvent, GestureSwipeUpdateEvent as PointerSwipeUpdate, MotionEvent,
            RelativeMotionEvent,
        },
        touch::{
            DownEvent, GrabStartData as TouchGrabStartData, MotionEvent as TouchMotion, OrientationEvent,
            ShapeEvent, TouchGrab, TouchInnerHandle, UpEvent,
        },
    },
    output::Output,
    utils::{IsAlive, Logical, Point, Rectangle, Size, SERIAL_COUNTER},
    wayland::{
        compositor::{self, with_states},
        input_method::InputMethodSeat,
        shell::wlr_layer::{KeyboardInteractivity, LayerSurface as WlrLayerSurface},
        virtual_keyboard::{VirtualKeyboardBackend, VirtualKeyboardDevice, VirtualKeyboardSpecialEvent},
    },
};

use crate::{output, protocols, shell, state::N9State};

const KEY_MUTE: u32 = 113;
const KEY_VOLUMEDOWN: u32 = 114;
const KEY_VOLUMEUP: u32 = 115;
const KEY_POWER: u32 = 116;
const KEY_SLEEP: u32 = 142;
const KEY_WAKEUP: u32 = 143;
const KEY_ESC: u32 = 1;

/// Keeps each finger on the surface under that finger.
///
/// Installed by the first down and removed when the last finger lifts, same
/// lifetime as `TouchDownGrab`. The first down is already delivered by
/// `DefaultGrab` with that finger's hit.
pub(crate) struct PerFingerDownGrab {
    start_data: TouchGrabStartData<N9State>,
    touch_points: usize,
}

impl PerFingerDownGrab {
    pub(crate) fn new(start_data: TouchGrabStartData<N9State>) -> Self {
        Self {
            start_data,
            touch_points: 1,
        }
    }
}

impl TouchGrab<N9State> for PerFingerDownGrab {
    fn down(
        &mut self,
        data: &mut N9State,
        handle: &mut TouchInnerHandle<'_, N9State>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &DownEvent,
    ) {
        // The first finger is delivered by `DefaultGrab` before this grab exists.
        let step = nav_pointer_down(data, i32::from(event.slot), event.location, event.time.millis(), false);
        if step.forward {
            handle.down(data, focus, event);
        }
        self.touch_points += 1;
        apply_nav_step(data, step);
    }

    fn up(&mut self, data: &mut N9State, handle: &mut TouchInnerHandle<'_, N9State>, event: &UpEvent) {
        let step = nav_pointer_up(data, i32::from(event.slot), event.time.millis());
        if super::touchscroll::up(i32::from(event.slot)) {
            // Клиент уже получил cancel: вместо up — конец прокрутки.
            nav_guard().client_dirty = false;
            term_axis(data, self.start_data.focus.clone(), None, event.time, None);
        } else if step.forward {
            handle.up(data, event);
        }
        self.touch_points = self.touch_points.saturating_sub(1);
        if self.touch_points == 0 {
            handle.unset_grab(self, data);
        }
        apply_nav_step(data, step);
    }

    fn motion(
        &mut self,
        data: &mut N9State,
        handle: &mut TouchInnerHandle<'_, N9State>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &TouchMotion,
    ) {
        // Delivery stays on the focus stored at down. The argument is the
        // surface currently under the finger, for grabs that look at it.
        let step = nav_pointer_motion(data, i32::from(event.slot), event.location, event.time.millis());
        if step.cancel_client {
            if super::touchscroll::abort() {
                term_axis(data, self.start_data.focus.clone(), None, event.time, None);
            }
            // `TouchInnerHandle::cancel` emits `wl_touch.cancel` only when a
            // frame marker is pending (smithay 24647fc). A libinput frame may
            // already have flushed the down. Prime the marker with the last
            // forwarded point, not this crossing motion, then cancel.
            let origin = output_logical_rect(data).loc.to_f64();
            handle.motion(
                data,
                focus,
                &TouchMotion {
                    slot: event.slot,
                    location: Point::from((step.prime_x + origin.x, step.prime_y + origin.y)),
                    time: event.time,
                },
            );
            handle.cancel(data);
        } else if step.forward {
            let slot = i32::from(event.slot);
            let loc = event.location;
            match super::touchscroll::motion(slot, loc.x, loc.y, event.time.millis()) {
                super::touchscroll::Step::Forward => handle.motion(data, focus, event),
                super::touchscroll::Step::Start(dy) => {
                    // Движение взводит метку кадра, иначе cancel не уйдёт (см. выше).
                    handle.motion(data, focus, event);
                    handle.cancel(data);
                    nav_guard().client_dirty = false;
                    term_axis(data, self.start_data.focus.clone(), Some(loc), event.time, Some(dy));
                }
                super::touchscroll::Step::Scroll(dy) => {
                    nav_guard().client_dirty = false;
                    term_axis(data, self.start_data.focus.clone(), Some(loc), event.time, Some(dy));
                }
            }
        }
        apply_nav_step(data, step);
    }

    fn frame(&mut self, data: &mut N9State, handle: &mut TouchInnerHandle<'_, N9State>) {
        // Skip the libinput frame that follows `wl_touch.cancel`: smithay already
        // consumed the pending marker, and an empty frame logs a warning. A later
        // down (second finger) sets the marker again and its frame is forwarded.
        if nav_frame_due() {
            handle.frame(data);
        }
    }

    fn cancel(&mut self, data: &mut N9State, handle: &mut TouchInnerHandle<'_, N9State>) {
        if super::touchscroll::abort() {
            term_axis(data, self.start_data.focus.clone(), None, smithay::backend::input::InputTime::now(), None);
        }
        nav_clear(data);
        handle.cancel(data);
        handle.unset_grab(self, data);
    }

    fn shape(
        &mut self,
        data: &mut N9State,
        handle: &mut TouchInnerHandle<'_, N9State>,
        event: &ShapeEvent,
    ) {
        if nav_slot_withheld(i32::from(event.slot)) {
            return;
        }
        nav_mark_client();
        handle.shape(data, event);
    }

    fn orientation(
        &mut self,
        data: &mut N9State,
        handle: &mut TouchInnerHandle<'_, N9State>,
        event: &OrientationEvent,
    ) {
        if nav_slot_withheld(i32::from(event.slot)) {
            return;
        }
        nav_mark_client();
        handle.orientation(data, event);
    }

    fn start_data(&self) -> &TouchGrabStartData<N9State> {
        &self.start_data
    }

    fn unset(&mut self, _data: &mut N9State) {}
}

pub fn process_input_event<B: InputBackend>(state: &mut N9State, event: InputEvent<B>) {
    purge_popups(state);
    // Панель погашена (DPMS off): указатель и жесты тачпада не доходят ни до клиентов,
    // ни до наших жестов. Касания режет `InputHub::dark_touch` в `touch_*_at` (общий путь со стендом).
    // Клавиши не трогаем: кнопку питания и громкость читает n9-powerd, он и будит экран.
    if !state.dpms_on && pointer_like(&event) {
        return;
    }
    match event {
        InputEvent::Keyboard { event } => {
            if physical_hotkey(state, event.key_code(), event.state()) {
                protocols::notify_activity(state);
                return;
            }
            forward_key(
                state,
                event.key_code(),
                event.state(),
                event.time(),
                KeyboardSource::MAIN,
                true,
                false,
            )
        }
        InputEvent::PointerMotion { event } => on_pointer_motion::<B>(state, event),
        InputEvent::PointerMotionAbsolute { event } => on_pointer_absolute::<B>(state, event),
        InputEvent::PointerButton { event } => on_pointer_button::<B>(state, event),
        InputEvent::PointerAxis { event } => on_pointer_axis::<B>(state, event),
        InputEvent::GestureSwipeBegin { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_swipe_begin(
                    state,
                    &GestureSwipeBeginEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                        fingers: event.fingers(),
                    },
                );
            }
        }
        InputEvent::GestureSwipeUpdate { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_swipe_update(
                    state,
                    &PointerSwipeUpdate {
                        time: event.time(),
                        delta: event.delta(),
                    },
                );
            }
        }
        InputEvent::GestureSwipeEnd { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_swipe_end(
                    state,
                    &GestureSwipeEndEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                        cancelled: event.cancelled(),
                    },
                );
            }
        }
        InputEvent::GesturePinchBegin { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_pinch_begin(
                    state,
                    &GesturePinchBeginEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                        fingers: event.fingers(),
                    },
                );
            }
        }
        InputEvent::GesturePinchUpdate { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_pinch_update(
                    state,
                    &PointerPinchUpdate {
                        time: event.time(),
                        delta: event.delta(),
                        scale: event.scale(),
                        rotation: event.rotation(),
                    },
                );
            }
        }
        InputEvent::GesturePinchEnd { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_pinch_end(
                    state,
                    &GesturePinchEndEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                        cancelled: event.cancelled(),
                    },
                );
            }
        }
        InputEvent::GestureHoldBegin { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_hold_begin(
                    state,
                    &GestureHoldBeginEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                        fingers: event.fingers(),
                    },
                );
            }
        }
        InputEvent::GestureHoldEnd { event } => {
            protocols::notify_activity(state);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_hold_end(
                    state,
                    &GestureHoldEndEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                        cancelled: event.cancelled(),
                    },
                );
            }
        }
        InputEvent::TouchDown { event } => on_touch_down::<B>(state, event),
        InputEvent::TouchMotion { event } => on_touch_motion::<B>(state, event),
        InputEvent::TouchUp { event } => on_touch_up::<B>(state, event),
        InputEvent::TouchCancel { .. } => {
            state.input_hub.dark_touch.clear();
            if !state.dpms_on {
                // Живые касания уже отменены в `screen_went_dark`.
                return;
            }
            protocols::notify_activity(state);
            cancel_touches(state);
        }
        InputEvent::TouchFrame { .. } => touch_frame(state),
        InputEvent::DeviceAdded { .. }
        | InputEvent::DeviceRemoved { .. }
        | InputEvent::TabletToolAxis { .. }
        | InputEvent::TabletToolProximity { .. }
        | InputEvent::TabletToolTip { .. }
        | InputEvent::TabletToolButton { .. }
        | InputEvent::SwitchToggle { .. }
        | InputEvent::Special(_) => {}
    }
}

impl smithay::wayland::virtual_keyboard::VirtualKeyboardHandler for N9State {
    fn process_virtual_keyboard_event(&mut self, event: InputEvent<VirtualKeyboardBackend>) {
        match event {
            InputEvent::DeviceAdded { device } => apply_vk_keymap(self, &device, false),
            InputEvent::Special(VirtualKeyboardSpecialEvent::KeymapChanged { device }) => {
                apply_vk_keymap(self, &device, true);
            }
            InputEvent::DeviceRemoved { device } => {
                if device.keymap().is_some() && self.input_hub.vk_keymap {
                    self.input_hub.vk_keymap = false;
                    if let Some(keyboard) = self.seat.get_keyboard() {
                        super::apply_configured_keymap(&keyboard, self);
                    }
                }
            }
            InputEvent::Keyboard { event } => {
                let device = event.device();
                let bypass = {
                    let grab = self.seat.input_method().keyboard_grab_client();
                    grab.is_some() && grab == device.client()
                };
                forward_key(
                    self,
                    event.key_code(),
                    event.state(),
                    event.time(),
                    device.source(),
                    false,
                    bypass,
                );
            }
            InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            }) => {
                protocols::notify_activity(self);
                let Some(keyboard) = self.seat.get_keyboard() else {
                    return;
                };
                keyboard.with_xkb_state(self, |mut context| {
                    context.set_modifier_mask(mods_depressed, mods_latched, mods_locked, group);
                });
            }
            _ => {}
        }
    }
}

fn apply_vk_keymap(state: &mut N9State, device: &VirtualKeyboardDevice, restore_if_empty: bool) {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    match device.keymap() {
        Some(keymap) => match keyboard.set_keymap_from_string(state, keymap.to_string()) {
            Ok(()) => state.input_hub.vk_keymap = true,
            Err(err) => tracing::warn!(?err, "virtual keyboard keymap rejected"),
        },
        None if restore_if_empty && state.input_hub.vk_keymap => {
            state.input_hub.vk_keymap = false;
            super::apply_configured_keymap(&keyboard, state);
        }
        None => {}
    }
}

fn forward_key(
    state: &mut N9State,
    keycode: Keycode,
    key_state: KeyState,
    time: smithay::backend::input::InputTime,
    source: KeyboardSource,
    filter_hw: bool,
    bypass_grab: bool,
) {
    protocols::notify_activity(state);
    if filter_hw && hw_key_dropped(keycode) {
        return;
    }
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    let serial = SERIAL_COUNTER.next_serial();
    if bypass_grab {
        // The grab client is forwarding its own unhandled keys. Sending them
        // back through the grab loops.
        if keyboard
            .input_intercept(source, state, keycode, key_state, |_, _, _| ())
            .is_some()
        {
            keyboard.input_forward_bypassing_grab(state, keycode, key_state, serial, time, true);
        }
    } else {
        keyboard.input_from_source::<(), _>(source, state, keycode, key_state, serial, time, |_, _, _| {
            FilterResult::Forward
        });
    }
}

static HOTKEYS: Mutex<super::hotkeys::Hotkeys> = Mutex::new(super::hotkeys::Hotkeys::new());

/// Сочетания физической клавиатуры. true — клавишу съели, клиенту не слать.
fn physical_hotkey(state: &mut N9State, keycode: Keycode, key_state: KeyState) -> bool {
    use super::hotkeys::{HotAction, Verdict};
    let locked = protocols::is_locked(state);
    let (verdict, action) = {
        let mut hot = HOTKEYS.lock().unwrap_or_else(|err| err.into_inner());
        hot.on_key(keycode.raw().saturating_sub(8), key_state == KeyState::Pressed, locked)
    };
    match action {
        Some(HotAction::Overview) => {
            tracing::info!("hotkey alt+tab");
            shell::overview_toggle(state);
        }
        Some(HotAction::PrevWindow) => nav_prev(state),
        Some(HotAction::CloseWindow) => {
            let top = shell::ftm_windows(state).into_iter().rev().find(|win| !win.minimized);
            if let Some(win) = top {
                tracing::info!("hotkey alt+f4");
                shell::ftm_close(state, &win.surface);
            }
        }
        Some(HotAction::Menu) => {
            // Super из «Задач»: сначала закрыть их, потом домой.
            shell::overview_show(state, false);
            let visible: Vec<_> = shell::ftm_windows(state)
                .into_iter()
                .filter(|win| !win.minimized)
                .map(|win| win.surface)
                .collect();
            let method = if visible.is_empty() { "ToggleDrawer" } else { "OpenDrawer" };
            for surface in &visible {
                shell::ftm_minimize(state, surface);
            }
            tracing::info!(method, "hotkey super");
            bus_job(state, BusJob::Shell(method));
        }
        None => {}
    }
    verdict == Verdict::Consume
}

fn hw_key_dropped(keycode: Keycode) -> bool {
    let evdev = keycode.raw().saturating_sub(8);
    matches!(
        evdev,
        KEY_MUTE | KEY_VOLUMEDOWN | KEY_VOLUMEUP | KEY_POWER | KEY_SLEEP | KEY_WAKEUP
    )
}

/// Мышь в «Задачах» ведёт себя как палец: клик по карточке, тяга вверх.
/// Не -1: однокасательный тачскрин без слотов приходит из smithay как -1.
const POINTER_SLOT: i32 = i32::MIN;
const BTN_LEFT: u32 = 0x110;

fn pointer_overview_button(state: &mut N9State, button: u32, button_state: ButtonState) -> bool {
    if button != BTN_LEFT {
        return false;
    }
    match button_state {
        ButtonState::Pressed => {
            let Some(pointer) = state.seat.get_pointer() else {
                return false;
            };
            let (_, _, x, y, _) = nav_local(state, pointer.current_location());
            shell::overview_touch_down(state, POINTER_SLOT, x, y)
        }
        ButtonState::Released => {
            if !shell::overview_owns_slot(state, POINTER_SLOT) {
                return false;
            }
            shell::overview_touch_up(state, POINTER_SLOT);
            true
        }
    }
}

fn pointer_overview_motion(state: &mut N9State, pos: Point<f64, Logical>) {
    if shell::overview_owns_slot(state, POINTER_SLOT) {
        let (_, _, x, y, _) = nav_local(state, pos);
        shell::overview_touch_motion(state, POINTER_SLOT, x, y);
    }
}

fn on_pointer_motion<B: InputBackend>(state: &mut N9State, event: B::PointerMotionEvent) {
    protocols::notify_activity(state);
    super::pointer_used(state);
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };
    let delta = event.delta();
    let pos = clamp_to_output(state, pointer.current_location() + delta);
    pointer_overview_motion(state, pos);
    let under = shell::surface_at(state, pos);
    pointer.relative_motion(
        state,
        under.clone(),
        &RelativeMotionEvent {
            delta,
            delta_unaccel: event.delta_unaccel(),
            time: event.time(),
        },
    );
    pointer.motion(
        state,
        under,
        &MotionEvent {
            location: pos,
            serial: SERIAL_COUNTER.next_serial(),
            time: event.time(),
        },
    );
    pointer.frame(state);
}

fn on_pointer_absolute<B: InputBackend>(
    state: &mut N9State,
    event: B::PointerMotionAbsoluteEvent,
) {
    protocols::notify_activity(state);
    super::pointer_used(state);
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };
    let pos = absolute_location(state, &event);
    pointer_overview_motion(state, pos);
    let under = shell::surface_at(state, pos);
    pointer.motion(
        state,
        under,
        &MotionEvent {
            location: pos,
            serial: SERIAL_COUNTER.next_serial(),
            time: event.time(),
        },
    );
    pointer.frame(state);
}

fn on_pointer_button<B: InputBackend>(state: &mut N9State, event: B::PointerButtonEvent) {
    protocols::notify_activity(state);
    super::pointer_used(state);
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };
    if pointer_overview_button(state, event.button_code(), event.state()) {
        return;
    }
    let serial = SERIAL_COUNTER.next_serial();
    if event.state() == ButtonState::Pressed && !pointer.is_grabbed() {
        let under = shell::surface_at(state, pointer.current_location());
        update_keyboard_focus(state, under.as_ref().map(|(surface, _)| surface));
    }
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };
    pointer.button(
        state,
        &ButtonEvent {
            button: event.button_code(),
            state: event.state(),
            serial,
            time: event.time(),
        },
    );
    pointer.frame(state);
}

fn on_pointer_axis<B: InputBackend>(state: &mut N9State, event: B::PointerAxisEvent) {
    protocols::notify_activity(state);
    super::pointer_used(state);
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };
    let source = event.source();
    let horizontal_amount = event.amount(Axis::Horizontal).unwrap_or_else(|| {
        event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.
    });
    let vertical_amount = event.amount(Axis::Vertical).unwrap_or_else(|| {
        event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.
    });
    let mut frame = AxisFrame::new(event.time())
        .source(source)
        .relative_direction(Axis::Horizontal, event.relative_direction(Axis::Horizontal))
        .relative_direction(Axis::Vertical, event.relative_direction(Axis::Vertical));
    if horizontal_amount != 0.0 {
        frame = frame.value(Axis::Horizontal, horizontal_amount);
        if let Some(discrete) = event.amount_v120(Axis::Horizontal) {
            frame = frame.v120(Axis::Horizontal, discrete as i32);
        }
    }
    if vertical_amount != 0.0 {
        frame = frame.value(Axis::Vertical, vertical_amount);
        if let Some(discrete) = event.amount_v120(Axis::Vertical) {
            frame = frame.v120(Axis::Vertical, discrete as i32);
        }
    }
    if source == AxisSource::Finger {
        if event.amount(Axis::Horizontal) == Some(0.0) {
            frame = frame.stop(Axis::Horizontal);
        }
        if event.amount(Axis::Vertical) == Some(0.0) {
            frame = frame.stop(Axis::Vertical);
        }
    }
    pointer.axis(state, frame);
    pointer.frame(state);
}

/// Прокрутка терминала пальцем: `wl_pointer.axis` (finger) поверхности, где начался жест.
/// `dy` — сдвиг пальца в dp; `None` — конец прокрутки (axis stop).
fn term_axis(
    state: &mut N9State,
    focus: Option<(WlSurface, Point<f64, Logical>)>,
    location: Option<Point<f64, Logical>>,
    time: smithay::backend::input::InputTime,
    dy: Option<f64>,
) {
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };
    if let Some(location) = location {
        pointer.motion(
            state,
            focus,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
    }
    let frame = AxisFrame::new(time).source(AxisSource::Finger);
    let frame = match dy {
        // Палец вниз — содержимое вниз, то есть прокрутка назад по истории.
        Some(dy) => frame.value(Axis::Vertical, -dy),
        None => frame.stop(Axis::Vertical),
    };
    pointer.axis(state, frame);
    pointer.frame(state);
}

/// Указатель и жесты тачпада: их при погашенной панели отбрасываем целиком.
/// Отпускание кнопки мыши в темноте тоже теряется; на телефоне мыши почти не бывает.
fn pointer_like<B: InputBackend>(event: &InputEvent<B>) -> bool {
    matches!(
        event,
        InputEvent::PointerMotion { .. }
            | InputEvent::PointerMotionAbsolute { .. }
            | InputEvent::PointerButton { .. }
            | InputEvent::PointerAxis { .. }
            | InputEvent::GestureSwipeBegin { .. }
            | InputEvent::GestureSwipeUpdate { .. }
            | InputEvent::GestureSwipeEnd { .. }
            | InputEvent::GesturePinchBegin { .. }
            | InputEvent::GesturePinchUpdate { .. }
            | InputEvent::GesturePinchEnd { .. }
            | InputEvent::GestureHoldBegin { .. }
            | InputEvent::GestureHoldEnd { .. }
    )
}

/// Касания при погашенной панели (п. 1 аудита 07.12): в кармане щека не должна набирать
/// PIN на замке и жать «Сбросить» в callui. Палец, опущенный в темноте, остаётся чужим до
/// подъёма, даже если экран за это время включили кнопкой: иначе клиент получит
/// motion/up без down. Касание экран не будит — это решает n9-powerd (`IdleResume`).
#[derive(Debug, Default)]
pub(super) struct DarkTouch {
    /// Слоты пальцев, опущенных при погашенной панели.
    slots: Vec<i32>,
    /// В текущем кадре хоть одно событие касания прошло: `frame` шлём. Сбрасывается на `frame`,
    /// иначе кадр с живым и «тёмным» пальцем (тёмный последним) остался бы без `frame`.
    passed: bool,
}

impl DarkTouch {
    /// `true` — событие отбросить.
    fn down(&mut self, dark: bool, slot: i32) -> bool {
        if !dark {
            // Новый down в слоте «тёмного» пальца при светлом экране: его up потерялся
            // (слот не опускается дважды). Слот забыть, иначе съедим первое касание.
            self.slots.retain(|s| *s != slot);
        } else if !self.slots.contains(&slot) {
            self.slots.push(slot);
        }
        self.pass(dark || self.slots.contains(&slot))
    }

    fn motion(&mut self, dark: bool, slot: i32) -> bool {
        self.pass(dark || self.slots.contains(&slot))
    }

    fn up(&mut self, dark: bool, slot: i32) -> bool {
        let ours = self.slots.contains(&slot);
        self.slots.retain(|s| *s != slot);
        self.pass(dark || ours)
    }

    /// Запомнить, что событие прошло; вернуть `drop` как есть.
    fn pass(&mut self, drop: bool) -> bool {
        self.passed |= !drop;
        drop
    }

    fn frame(&mut self, dark: bool) -> bool {
        let drop = dark || !self.passed;
        self.passed = false;
        drop
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.passed = false;
    }
}

/// Отменить все живые касания: клиентам `wl_touch.cancel`, наши жесты и «Задачи» сбросить.
fn cancel_touches(state: &mut N9State) {
    nav_clear(state);
    super::tapmark::cancel_all();
    // Слоты «Задач» тоже: иначе следующее касание считается вторым пальцем.
    shell::overview_touch_cancel(state);
    if let Some(touch) = state.seat.get_touch() {
        touch.cancel(state);
    }
}

/// Панель погасла: пальцы, лежащие на экране, у клиентов отменяем, иначе их `up`
/// (уже в темноте) отбросится и клиент навсегда увидит палец опущенным.
pub(crate) fn screen_went_dark(state: &mut N9State) {
    state.input_hub.dark_touch.clear();
    cancel_touches(state);
}

fn on_touch_down<B: InputBackend>(state: &mut N9State, event: B::TouchDownEvent) {
    if state.dpms_on {
        super::touch_used(state);
    }
    let pos = absolute_location(state, &event);
    touch_down_at(state, event.slot(), pos, event.time());
}

fn on_touch_motion<B: InputBackend>(state: &mut N9State, event: B::TouchMotionEvent) {
    let pos = absolute_location(state, &event);
    touch_motion_at(state, event.slot(), pos, event.time());
}

fn on_touch_up<B: InputBackend>(state: &mut N9State, event: B::TouchUpEvent) {
    touch_up_at(state, event.slot(), event.time());
}

/// Общий путь касания: libinput/winit и скрипт стенда (`input::script`) идут сюда.
/// `pos` в логических координатах композитора (dp).
pub(crate) fn touch_down_at(
    state: &mut N9State,
    slot: smithay::backend::input::TouchSlot,
    pos: Point<f64, Logical>,
    time: smithay::backend::input::InputTime,
) {
    if state.input_hub.dark_touch.down(!state.dpms_on, slot.into()) {
        return;
    }
    protocols::notify_activity(state);
    // Открытые «Задачи» забирают касание целиком: карточки, лента, «Закрыть все».
    let (_, _, lx, ly, _) = nav_local(state, pos);
    if shell::overview_touch_down(state, slot.into(), lx, ly) {
        return;
    }
    super::tapmark::down(slot.into(), pos.x, pos.y);
    let mut under = shell::surface_at(state, pos);
    if shell::dismiss_popup_on_touch(state, under.as_ref().map(|(surface, _)| surface)) {
        under = shell::surface_at(state, pos);
    }
    let ime = under.as_ref().is_some_and(|(surface, _)| surface_is_ime(state, surface));
    touch_down_on(state, slot, pos, time, under, ime);
}

/// Палец на экранной клавиатуре: её layer-поверхность (или подповерхность) либо
/// всплывашка метода ввода (альтернативы долгого нажатия).
fn surface_is_ime(state: &N9State, surface: &WlSurface) -> bool {
    if state.input_hub.popups.iter().any(|popup| popup.alive() && popup.wl_surface() == surface) {
        return true;
    }
    let map = smithay::desktop::layer_map_for_output(&state.output);
    map.layer_for_surface(surface, smithay::desktop::WindowSurfaceType::ALL)
        .is_some_and(|layer| layer.namespace() == IME_NAMESPACE)
}

/// Вторая половина `touch_down_at`: цель уже найдена. Тесты зовут напрямую,
/// потому что без клиента в headless-состоянии нет layer-поверхности клавиатуры.
fn touch_down_on(
    state: &mut N9State,
    slot: smithay::backend::input::TouchSlot,
    pos: Point<f64, Logical>,
    time: smithay::backend::input::InputTime,
    under: Option<(WlSurface, Point<f64, Logical>)>,
    ime: bool,
) {
    update_keyboard_focus(state, under.as_ref().map(|(surface, _)| surface));
    if nav_fingers_empty() {
        let terminal = under
            .as_ref()
            .and_then(|(surface, _)| shell::app_id_of(state, surface))
            .is_some_and(|app_id| super::touchscroll::is_terminal(&app_id));
        super::touchscroll::begin(slot.into(), pos.x, pos.y, time.millis(), terminal);
    } else {
        super::touchscroll::extra_finger();
    }
    let Some(touch) = state.seat.get_touch() else {
        return;
    };
    // Later fingers are recorded in `PerFingerDownGrab::down`.
    if nav_fingers_empty() {
        let step = nav_pointer_down(state, slot.into(), pos, time.millis(), ime);
        apply_nav_step(state, step);
    }
    touch.down(
        state,
        under,
        &DownEvent {
            slot,
            location: pos,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        },
    );
}

pub(crate) fn touch_motion_at(
    state: &mut N9State,
    slot: smithay::backend::input::TouchSlot,
    pos: Point<f64, Logical>,
    time: smithay::backend::input::InputTime,
) {
    if state.input_hub.dark_touch.motion(!state.dpms_on, slot.into()) {
        return;
    }
    protocols::notify_activity(state);
    crate::stats::touch();
    if shell::overview_owns_slot(state, slot.into()) {
        let (_, _, lx, ly, _) = nav_local(state, pos);
        shell::overview_touch_motion(state, slot.into(), lx, ly);
        return;
    }
    super::tapmark::motion(slot.into(), pos.x, pos.y);
    let Some(touch) = state.seat.get_touch() else {
        return;
    };
    let under = shell::surface_at(state, pos);
    touch.motion(
        state,
        under,
        &TouchMotion {
            slot,
            location: pos,
            time,
        },
    );
}

pub(crate) fn touch_up_at(
    state: &mut N9State,
    slot: smithay::backend::input::TouchSlot,
    time: smithay::backend::input::InputTime,
) {
    if state.input_hub.dark_touch.up(!state.dpms_on, slot.into()) {
        return;
    }
    protocols::notify_activity(state);
    if shell::overview_owns_slot(state, slot.into()) {
        shell::overview_touch_up(state, slot.into());
        super::tapmark::cancel_all();
        return;
    }
    super::tapmark::up(slot.into());
    let Some(touch) = state.seat.get_touch() else {
        return;
    };
    touch.up(
        state,
        &UpEvent {
            slot,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        },
    );
}

pub(crate) fn touch_frame(state: &mut N9State) {
    if state.input_hub.dark_touch.frame(!state.dpms_on) {
        return;
    }
    protocols::notify_activity(state);
    if let Some(touch) = state.seat.get_touch() {
        touch.frame(state);
    }
}

fn update_keyboard_focus(state: &mut N9State, hit: Option<&WlSurface>) {
    let before = state.seat.get_keyboard().and_then(|keyboard| keyboard.current_focus());
    if protocols::is_locked(state) {
        // callui or the lock surface. A layer must not take the keyboard.
        shell::focus_top(state);
    } else if exclusive_layer_mapped(state) {
        // Exclusive keeps the keyboard even when the finger is elsewhere.
        shell::focus_top(state);
    } else {
        match hit {
            Some(surface) => match layer_keyboard(state, surface) {
                Some((layer, KeyboardInteractivity::OnDemand | KeyboardInteractivity::Exclusive)) => {
                    // OnDemand only reaches here because the finger is on that surface.
                    // focus_top would put the keyboard back on the top window.
                    set_keyboard_focus(state, Some(layer));
                }
                Some((_, KeyboardInteractivity::None)) => {
                    if !super::text::hidden_by_button(state) {
                        shell::focus_top(state);
                    }
                }
                None => {
                    shell::focus_top(state);
                    if is_toplevel(surface) || is_lock_surface(state, surface) || is_popup(surface) {
                        set_keyboard_focus(state, Some(surface.clone()));
                    }
                }
            },
            None => shell::focus_top(state),
        }
    }
    let after = state.seat.get_keyboard().and_then(|keyboard| keyboard.current_focus());
    if before != after {
        state.needs_redraw = true;
    }
}

fn set_keyboard_focus(state: &mut N9State, focus: Option<WlSurface>) {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    keyboard.set_focus(state, focus, SERIAL_COUNTER.next_serial());
}

fn exclusive_layer_mapped(state: &N9State) -> bool {
    let map = layer_map_for_output(&state.output);
    let layers: Vec<_> = map.layers().cloned().collect();
    drop(map);
    layers.into_iter().any(|layer| {
        let cached = layer.cached_state();
        layer.alive()
            && cached.last_acked.is_some()
            && cached.keyboard_interactivity == KeyboardInteractivity::Exclusive
    })
}

fn layer_keyboard(state: &N9State, surface: &WlSurface) -> Option<(WlSurface, KeyboardInteractivity)> {
    let mut current = Some(surface.clone());
    for _ in 0..32 {
        let Some(node) = current else {
            break;
        };
        for layer in state.layer_shell_state.layer_surfaces() {
            if layer.wl_surface() == &node {
                let interactivity = layer_interactivity(&layer);
                return Some((node, interactivity));
            }
        }
        current = parent_surface(&node);
    }
    None
}

fn layer_interactivity(layer: &WlrLayerSurface) -> KeyboardInteractivity {
    layer.with_cached_state(|cached| cached.keyboard_interactivity)
}

fn parent_surface(surface: &WlSurface) -> Option<WlSurface> {
    if let Some(parent) = compositor::get_parent(surface) {
        return Some(parent);
    }
    with_states(surface, |states| {
        states
            .data_map
            .get::<smithay::wayland::shell::xdg::XdgPopupSurfaceData>()
            .and_then(|data| data.lock().ok()?.parent.clone())
    })
}

fn is_toplevel(surface: &WlSurface) -> bool {
    compositor::get_role(surface) == Some(smithay::wayland::shell::xdg::XDG_TOPLEVEL_ROLE)
}

fn is_popup(surface: &WlSurface) -> bool {
    compositor::get_role(surface) == Some(smithay::wayland::shell::xdg::XDG_POPUP_ROLE)
}

fn is_lock_surface(state: &N9State, surface: &WlSurface) -> bool {
    protocols::lock_wl_surface(state).as_ref() == Some(surface)
}

fn absolute_location<B, E>(state: &N9State, event: &E) -> Point<f64, Logical>
where
    B: InputBackend,
    E: AbsolutePositionEvent<B>,
{
    let output = &state.output;
    let logical = untransformed_logical(output);
    let transform = output.current_transform();
    let space = transform.invert().transform_size(logical);
    transform.transform_point_in(event.position_transformed(space), &space.to_f64())
        + output.current_location().to_f64()
}

fn clamp_to_output(state: &N9State, pos: Point<f64, Logical>) -> Point<f64, Logical> {
    let rect = output_logical_rect(state);
    let x0 = rect.loc.x as f64;
    let y0 = rect.loc.y as f64;
    let x1 = x0 + (rect.size.w.max(1) - 1) as f64;
    let y1 = y0 + (rect.size.h.max(1) - 1) as f64;
    Point::from((pos.x.clamp(x0, x1), pos.y.clamp(y0, y1)))
}

pub(crate) fn output_logical_rect(state: &N9State) -> Rectangle<i32, Logical> {
    let output = &state.output;
    let logical = untransformed_logical(output);
    let size = output.current_transform().transform_size(logical);
    Rectangle::new(output.current_location(), size)
}

fn untransformed_logical(output: &Output) -> Size<i32, Logical> {
    let mode = output
        .current_mode()
        .map(|mode| mode.size)
        .unwrap_or_else(|| Size::from(output::panel_size()));
    mode.to_f64()
        .to_logical(output.current_scale().fractional_scale())
        .to_i32_round()
}

fn purge_popups(state: &mut N9State) {
    let before = state.input_hub.popups.len();
    state.input_hub.popups.retain(|popup| popup.alive());
    if state.input_hub.popups.len() != before {
        state.needs_redraw = true;
    }
}

// --- Android edge gestures -------------------------------------------------
//
// Logical coordinates are dp. The bottom band is 24 dp and each side band is
// 20 dp. A shift under 8 dp stays a tap. `N9State` cannot grow a field, so the
// finger machine lives in a static mutex. The bottom gesture only reports the
// finger; `shell::overview` moves the window and decides on release.

/// Нижняя зона жеста. Android: navigation_bar_gesture_height около 32 dp; берём 28 как
/// компромисс: нижний ряд кнопок приложения (тапы) не затрагивается, а палец попадает
/// в зону охотнее, чем в прежние 24.
const NAV_BOTTOM: f64 = 28.0;
const NAV_SIDE: f64 = 20.0;
/// Touch slop Android (ViewConfiguration) = 8 dp.
const NAV_SLOP: f64 = 8.0;
/// «Назад»: внутрь на 20 dp (Android: navigation_edge_action_drag_threshold = 16 dp,
/// чуть больше, чтобы дрожь у края не считалась жестом).
const NAV_BACK_COMMIT: f64 = 20.0;
/// «Назад» по броску внутрь: минимальный путь и скорость, dp и dp/с.
const NAV_BACK_FLING_MIN: f64 = 10.0;
const NAV_BACK_FLING_SPEED: f64 = 500.0;
/// Откат от максимального пути внутрь, после которого «Назад» отменяется
/// (Android: deactivation 32 dp; при нашем коротком пороге половина).
const NAV_BACK_RETREAT: f64 = 16.0;
/// Пауза «палец почти встал»: 200 мс со скоростью < 80 dp/с (0.08 dp/мс), при этом
/// палец за окно паузы сдвинулся не больше NAV_PAUSE_DRIFT. Иначе медленное, но
/// непрерывное движение вверх считалось бы остановкой.
const NAV_PAUSE_MS: u32 = 200;
const NAV_PAUSE_SPEED: f64 = 0.08;
const NAV_PAUSE_DRIFT: f64 = 6.0;
/// Скорость считается по точкам не старше этого окна, мс; если последняя точка
/// старше NAV_VEL_STALE_MS перед отпусканием, палец стоял, скорость 0.
const NAV_VEL_WINDOW_MS: u32 = 100;
const NAV_VEL_STALE_MS: u32 = 80;
const NAV_VEL_MIN_DT_MS: u32 = 10;
/// Пересмотр решения «отдать клиенту»: пока палец не ушёл дальше NAV_RECLASS_MAX dp
/// от старта и прошло не больше NAV_RECLASS_MS мс, жест ещё можно взять. Дальше это
/// явно жест клиента (скролл), его не отбираем.
const NAV_RECLASS_MAX: f64 = 48.0;
const NAV_RECLASS_MS: u32 = 350;
/// Порог жеста, если палец лёг на экранную клавиатуру. У Android клавиатура стоит над
/// полосой жестов; у нас нижний ряд (пробел, «,», «.») заходит в нижние 28 dp, а при
/// быстром наборе палец съезжает вверх на 8–12 dp. Удвоенный slop отличает жест от нажатия.
const NAV_IME_SLOP: f64 = 16.0;
/// Пространство имён layer-поверхности экранной клавиатуры (n9-keyboard/src/app.rs).
const IME_NAMESPACE: &str = "n9-keyboard";

const SHELL_DEST: &str = "org.n9.Shell1";
const SHELL_PATH: &str = "/org/n9/Shell";
const SHELL_IFACE: &str = "org.n9.Shell1";

static NAV: Mutex<NavGesture> = Mutex::new(NavGesture::empty());

/// Стрелка «Назад» у края. Жест снизу ничего здесь не рисует: окно сжимает
/// режим «Задачи» композитора ([`shell::overview_begin_drag`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavVisual {
    pub back_side: i8,
    pub back_progress: f32,
}

impl NavVisual {
    const fn idle() -> Self {
        Self {
            back_side: 0,
            back_progress: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavAction {
    Back,
    /// Свайп вверх по клавиатуре без окна приложения (поиск оболочки): спрятать
    /// клавиатуру и домой. С окном жест ведёт «Задачи» как обычно.
    ImeHome,
}

/// Жест от нижнего края: машина только сообщает палец, решает модель «Задач»
/// (`overview::decide` по скорости и положению отпускания).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NavDrag {
    Begin { x0: f64, y0: f64, x: f64, y: f64 },
    Move { x: f64, y: f64 },
    Release { vx: f64, vy: f64, paused: bool },
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct NavStep {
    pub forward: bool,
    pub cancel_client: bool,
    pub prime_x: f64,
    pub prime_y: f64,
    pub action: Option<NavAction>,
    pub drag: Option<NavDrag>,
    pub dirty: bool,
}

impl NavStep {
    fn forward() -> Self {
        Self {
            forward: true,
            cancel_client: false,
            prime_x: 0.0,
            prime_y: 0.0,
            action: None,
            drag: None,
            dirty: false,
        }
    }

    fn swallow() -> Self {
        Self {
            forward: false,
            ..Self::forward()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavKind {
    Idle,
    Undecided,
    Pass,
    /// Снизу над приложением: вверх (домой/задачи) или вдоль края (соседнее окно).
    Bottom,
    /// Снизу вверх по клавиатуре, под ней нет окна приложения.
    ImeHome,
    Back,
    Dead,
}

#[derive(Clone, Copy, Debug)]
struct NavFinger {
    slot: i32,
    x0: f64,
    y0: f64,
    x: f64,
    y: f64,
    sent_x: f64,
    sent_y: f64,
    t: u32,
    t0: u32,
    slow_since: Option<u32>,
    slow_x: f64,
    slow_y: f64,
    pts: [(u32, f64, f64); 6],
    pts_n: usize,
}

impl NavFinger {
    fn new(slot: i32, x: f64, y: f64, t: u32) -> Self {
        Self {
            slot,
            x0: x,
            y0: y,
            x,
            y,
            sent_x: x,
            sent_y: y,
            t,
            t0: t,
            slow_since: None,
            slow_x: x,
            slow_y: y,
            pts: {
                let mut pts = [(0, 0.0, 0.0); 6];
                pts[0] = (t, x, y);
                pts
            },
            pts_n: 1,
        }
    }

    /// Скорость пальца (dx, dy) в dp/с на момент `now`. Нет свежих точек: палец стоит.
    fn velocity(&self, now: u32) -> (f64, f64) {
        if self.pts_n == 0 {
            return (0.0, 0.0);
        }
        let last = self.pts[self.pts_n - 1];
        if now.wrapping_sub(last.0) >= NAV_VEL_STALE_MS {
            return (0.0, 0.0);
        }
        let mut base = None;
        for p in &self.pts[..self.pts_n - 1] {
            if last.0.wrapping_sub(p.0) <= NAV_VEL_WINDOW_MS {
                base = Some(*p);
                break;
            }
        }
        let Some(base) = base else { return (0.0, 0.0) };
        let dt = last.0.wrapping_sub(base.0);
        if dt < NAV_VEL_MIN_DT_MS {
            return (0.0, 0.0);
        }
        let k = 1000.0 / f64::from(dt);
        ((last.1 - base.1) * k, (last.2 - base.2) * k)
    }

    fn move_to(&mut self, x: f64, y: f64, time_ms: u32, forwarded: bool) {
        let dt = time_ms.wrapping_sub(self.t);
        let dist = ((x - self.x).powi(2) + (y - self.y).powi(2)).sqrt();
        if dt == 0 {
            if dist > 0.5 {
                self.slow_since = None;
            }
        } else {
            let speed = dist / f64::from(dt);
            if speed < NAV_PAUSE_SPEED {
                let drifted = (x - self.slow_x).hypot(y - self.slow_y) > NAV_PAUSE_DRIFT;
                if self.slow_since.is_none() || drifted {
                    self.slow_since = Some(self.t);
                    self.slow_x = self.x;
                    self.slow_y = self.y;
                }
            } else {
                self.slow_since = None;
            }
        }
        self.x = x;
        self.y = y;
        self.t = time_ms;
        if self.pts_n == self.pts.len() {
            self.pts.copy_within(1.., 0);
            self.pts_n -= 1;
        }
        self.pts[self.pts_n] = (time_ms, x, y);
        self.pts_n += 1;
        if forwarded {
            self.sent_x = x;
            self.sent_y = y;
        }
    }
}

/// Edge-gesture state. Unit tests drive `on_down` / `on_motion` / `on_up` with no display.
pub(crate) struct NavGesture {
    locked: bool,
    width: f64,
    height: f64,
    fingers: Vec<NavFinger>,
    primary: Option<i32>,
    kind: NavKind,
    back_side: i8,
    stolen: bool,
    /// Поверх дома открыто окно приложения. Без окна свайп снизу отдаётся оболочке:
    /// на домашнем экране он открывает меню приложений.
    app_shown: bool,
    /// Палец лёг на экранную клавиатуру (layer `n9-keyboard` или её всплывашку).
    /// Над ней «Назад» работает и без окна, вдоль нижнего края — пробел (курсор).
    over_ime: bool,
    /// Системные жесты с краёв. С 05.12 по умолчанию выключены: навигация — кнопками
    /// панели оболочки (n9-gesture). Включить обратно: N9_GESTURES=1.
    enabled: bool,
    /// Касание ушло клиенту (Pass), но жест ещё можно взять, если палец явно пошёл
    /// вверх/внутрь (см. NAV_RECLASS_*). Клиенту при этом уйдёт cancel.
    reclass: bool,
    /// Максимальный путь внутрь у жеста «Назад» (для отмены откатом).
    back_peak: f64,
    /// A client touch event since the last forwarded frame still needs `wl_touch.frame`.
    client_dirty: bool,
    visual: NavVisual,
}

impl NavGesture {
    const fn empty() -> Self {
        Self {
            locked: false,
            width: 1.0,
            height: 1.0,
            fingers: Vec::new(),
            primary: None,
            kind: NavKind::Idle,
            back_side: 0,
            stolen: false,
            app_shown: true,
            over_ime: false,
            enabled: false,
            reclass: false,
            back_peak: 0.0,
            client_dirty: false,
            visual: NavVisual::idle(),
        }
    }

    #[cfg(test)]
    pub(crate) fn new(width: f64, height: f64, locked: bool) -> Self {
        let mut gesture = Self::empty();
        gesture.width = width.max(1.0);
        gesture.height = height.max(1.0);
        gesture.locked = locked;
        gesture.enabled = true;
        gesture
    }

    fn set_screen(&mut self, width: f64, height: f64, locked: bool) {
        if width > 0.0 {
            self.width = width;
        }
        if height > 0.0 {
            self.height = height;
        }
        self.locked = locked;
    }

    #[cfg(test)]
    pub(crate) fn visual(&self) -> NavVisual {
        self.visual
    }

    /// Идёт жест снизу: модель «Задач» ведёт окно за пальцем.
    fn dragging(&self) -> bool {
        self.stolen && self.kind == NavKind::Bottom
    }

    pub(crate) fn on_down(&mut self, slot: i32, x: f64, y: f64, time_ms: u32) -> NavStep {
        if self.locked {
            // A gesture cut by the lock must not keep swallowing new lock-screen touches.
            if self.fingers.is_empty() {
                self.stolen = false;
                self.primary = None;
            }
            return NavStep::forward();
        }
        if self.fingers.iter().any(|finger| finger.slot == slot) {
            return NavStep::forward();
        }
        if !self.fingers.is_empty() {
            // Второй палец: жест отменяется, окно возвращается на место пружиной.
            let drag = self.dragging().then_some(NavDrag::Cancel);
            self.kind = NavKind::Dead;
            let dirty = self.reset_visual();
            self.fingers.push(NavFinger::new(slot, x, y, time_ms));
            return NavStep {
                dirty,
                drag,
                ..NavStep::forward()
            };
        }
        self.primary = Some(slot);
        self.stolen = false;
        self.back_side = 0;
        self.back_peak = 0.0;
        self.reclass = false;
        self.kind = if self.in_zone(x, y) {
            NavKind::Undecided
        } else {
            NavKind::Pass
        };
        self.fingers.push(NavFinger::new(slot, x, y, time_ms));
        NavStep::forward()
    }

    pub(crate) fn on_motion(&mut self, slot: i32, x: f64, y: f64, time_ms: u32) -> NavStep {
        if self.locked {
            if self.stolen && self.primary == Some(slot) {
                return NavStep::swallow();
            }
            return NavStep::forward();
        }
        let Some(idx) = self.fingers.iter().position(|finger| finger.slot == slot) else {
            return NavStep::forward();
        };
        if self.primary != Some(slot) {
            self.fingers[idx].move_to(x, y, time_ms, true);
            return NavStep::forward();
        }
        // Once this finger was cancelled, later samples stay here. A second
        // finger sets `Dead` but must not resume delivery of the primary slot.
        if self.stolen {
            let before = self.visual;
            self.fingers[idx].move_to(x, y, time_ms, false);
            let mut step = NavStep::swallow();
            match self.kind {
                NavKind::Bottom => step.drag = Some(NavDrag::Move { x, y }),
                NavKind::Back => self.refresh_visual(),
                _ => {}
            }
            step.dirty = self.visual != before;
            return step;
        }
        if self.kind == NavKind::Dead || (self.kind == NavKind::Pass && !self.reclass) {
            self.fingers[idx].move_to(x, y, time_ms, true);
            return NavStep::forward();
        }
        if self.kind == NavKind::Pass {
            // Жест отдан клиенту, но пока палец недалеко от старта, пересматриваем.
            let f = self.fingers[idx];
            let dx = x - f.x0;
            let dy = y - f.y0;
            let dist = dx.hypot(dy);
            if dist > NAV_RECLASS_MAX || time_ms.wrapping_sub(f.t0) > NAV_RECLASS_MS {
                self.reclass = false;
            } else if dist >= NAV_SLOP {
                let kind = self.classify(dx, dy);
                if kind != NavKind::Pass {
                    self.reclass = false;
                    return self.take(idx, kind, x, y, time_ms);
                }
            }
            self.fingers[idx].move_to(x, y, time_ms, true);
            return NavStep::forward();
        }

        let f = self.fingers[idx];
        let dx = x - f.x0;
        let dy = y - f.y0;
        let slop = if self.over_ime { NAV_IME_SLOP } else { NAV_SLOP };
        if dx.hypot(dy) < slop {
            self.fingers[idx].move_to(x, y, time_ms, true);
            return NavStep::forward();
        }
        let kind = self.classify(dx, dy);
        if kind == NavKind::Pass {
            self.kind = NavKind::Pass;
            // На домашнем экране Pass задуман (жест оболочки), там не пересматриваем.
            // Клавиатура свой жест (пробел, полоса терминала) уже начала: не отбираем.
            self.reclass = self.app_shown && !self.over_ime;
            self.fingers[idx].move_to(x, y, time_ms, true);
            return NavStep::forward();
        }
        self.take(idx, kind, x, y, time_ms)
    }

    /// Забрать палец у клиента: cancel с последней отданной точкой.
    fn take(&mut self, idx: usize, kind: NavKind, x: f64, y: f64, time_ms: u32) -> NavStep {
        let sent_x = self.fingers[idx].sent_x;
        let sent_y = self.fingers[idx].sent_y;
        let before = self.visual;
        self.fingers[idx].move_to(x, y, time_ms, false);
        self.kind = kind;
        self.stolen = true;
        let drag = if kind == NavKind::Bottom {
            let f = self.fingers[idx];
            Some(NavDrag::Begin {
                x0: f.x0,
                y0: f.y0,
                x,
                y,
            })
        } else {
            self.refresh_visual();
            None
        };
        NavStep {
            forward: false,
            cancel_client: true,
            prime_x: sent_x,
            prime_y: sent_y,
            action: None,
            drag,
            dirty: self.visual != before,
        }
    }

    pub(crate) fn on_up(&mut self, slot: i32, time_ms: u32) -> NavStep {
        if self.locked {
            let primary = self.primary == Some(slot);
            let swallow = self.stolen && primary;
            let drag = (primary && self.dragging()).then_some(NavDrag::Cancel);
            self.remove_finger(slot);
            // Блокировка могла наступить посреди жеста: без сброса отобранный
            // слот глотал бы все касания до разблокировки.
            if primary {
                self.primary = None;
                self.stolen = false;
                self.reset_visual();
                self.kind = if self.fingers.is_empty() { NavKind::Idle } else { NavKind::Dead };
            }
            if self.fingers.is_empty() {
                self.reset_machine();
            }
            return NavStep {
                drag,
                ..if swallow {
                    NavStep::swallow()
                } else {
                    NavStep::forward()
                }
            };
        }
        let primary = self.primary == Some(slot);
        let was_stolen = self.stolen && primary;
        let mut action = None;
        let mut drag = None;
        if primary && self.stolen {
            match self.kind {
                NavKind::Back => action = self.back_action(slot, time_ms),
                NavKind::Bottom => drag = self.release(slot, time_ms),
                NavKind::ImeHome => action = self.ime_home_action(slot, time_ms),
                _ => {}
            }
        }
        let dirty = if primary { self.reset_visual() } else { false };
        self.remove_finger(slot);
        if primary {
            self.primary = None;
            self.stolen = false;
            self.kind = if self.fingers.is_empty() {
                NavKind::Idle
            } else {
                NavKind::Dead
            };
        } else if self.fingers.is_empty() {
            self.reset_machine();
        }
        NavStep {
            forward: !was_stolen,
            cancel_client: false,
            prime_x: 0.0,
            prime_y: 0.0,
            action,
            drag,
            dirty,
        }
    }

    /// Жест снизу прерван снаружи (cancel libinput, блокировка). Что отменить в модели.
    fn abort(&mut self) -> Option<NavDrag> {
        let drag = self.dragging().then_some(NavDrag::Cancel);
        self.reset_machine();
        drag
    }

    fn remove_finger(&mut self, slot: i32) {
        self.fingers.retain(|finger| finger.slot != slot);
    }

    fn reset_machine(&mut self) {
        self.fingers.clear();
        self.primary = None;
        self.kind = NavKind::Idle;
        self.back_side = 0;
        self.stolen = false;
        self.reclass = false;
        self.back_peak = 0.0;
        self.client_dirty = false;
        self.visual = NavVisual::idle();
    }

    fn reset_visual(&mut self) -> bool {
        let changed = self.visual != NavVisual::idle();
        self.visual = NavVisual::idle();
        self.back_side = 0;
        self.back_peak = 0.0;
        changed
    }

    fn in_zone(&self, x: f64, y: f64) -> bool {
        self.enabled && (y >= self.height - NAV_BOTTOM || x <= NAV_SIDE || x >= self.width - NAV_SIDE)
    }

    fn classify(&mut self, dx: f64, dy: f64) -> NavKind {
        let Some(finger) = self.fingers.iter().find(|finger| Some(finger.slot) == self.primary) else {
            return NavKind::Pass;
        };
        let in_bottom = finger.y0 >= self.height - NAV_BOTTOM;
        let in_left = finger.x0 <= NAV_SIDE;
        let in_right = finger.x0 >= self.width - NAV_SIDE;
        let inward = (in_left && dx > 0.0) || (in_right && dx < 0.0);
        // Без окна приложения боковой жест — листание страниц оболочки, не «Назад».
        // Над клавиатурой оболочка палец не получает: там «Назад» (спрятать клавиатуру).
        let back_ok = self.app_shown || self.over_ime;
        if (in_left || in_right) && inward && dx.abs() > dy.abs() && back_ok {
            self.back_side = if in_left { -1 } else { 1 };
            return NavKind::Back;
        }
        if !in_bottom {
            return NavKind::Pass;
        }
        if self.over_ime {
            // Над клавиатурой только явный подъём; вдоль края — свайп пробела (курсор).
            if dy < 0.0 && -dy > dx.abs() {
                return if self.app_shown { NavKind::Bottom } else { NavKind::ImeHome };
            }
            return NavKind::Pass;
        }
        if !self.app_shown {
            return NavKind::Pass;
        }
        // Вверх — к дому/задачам; вдоль края в любую сторону — соседнее окно.
        // Вниз (палец съехал к краю) — клиенту.
        if dy < 0.0 || dx.abs() > dy.abs() {
            return NavKind::Bottom;
        }
        NavKind::Pass
    }

    fn paused_slot(&self, slot: i32, now: u32) -> bool {
        let Some(finger) = self.fingers.iter().find(|finger| finger.slot == slot) else {
            return false;
        };
        if let Some(start) = finger.slow_since {
            if now.wrapping_sub(start) >= NAV_PAUSE_MS {
                return true;
            }
        }
        // Libinput sends nothing while the finger rests. The gap is the pause.
        now.wrapping_sub(finger.t) >= NAV_PAUSE_MS
    }

    fn release(&self, slot: i32, now: u32) -> Option<NavDrag> {
        let finger = self.fingers.iter().find(|finger| finger.slot == slot)?;
        let (vx, vy) = finger.velocity(now);
        Some(NavDrag::Release {
            vx,
            vy,
            paused: self.paused_slot(slot, now),
        })
    }

    /// Подъём по клавиатуре без окна: те же пороги «Домой», что у модели «Задач».
    fn ime_home_action(&self, slot: i32, now: u32) -> Option<NavAction> {
        use crate::shell::overview::{HOME_FLING_MIN, HOME_FLING_SPEED, HOME_LIFT};
        let finger = self.fingers.iter().find(|finger| finger.slot == slot)?;
        let lift = (finger.y0 - finger.y).max(0.0);
        let (_, vy) = finger.velocity(now);
        let fling = -vy >= HOME_FLING_SPEED && lift >= HOME_FLING_MIN;
        (fling || lift >= HOME_LIFT).then_some(NavAction::ImeHome)
    }

    fn back_action(&self, slot: i32, now: u32) -> Option<NavAction> {
        let finger = self.fingers.iter().find(|finger| finger.slot == slot)?;
        let dx = finger.x - finger.x0;
        let dy = finger.y - finger.y0;
        let (vx, _) = finger.velocity(now);
        let sign = if self.back_side < 0 { 1.0 } else { -1.0 };
        let inward = sign * dx;
        let v_in = sign * vx;
        if dx.abs() <= dy.abs() {
            return None;
        }
        let fling = inward >= NAV_BACK_FLING_MIN && v_in >= NAV_BACK_FLING_SPEED;
        let retreated = self.back_peak - inward >= NAV_BACK_RETREAT;
        (fling || (inward >= NAV_BACK_COMMIT && !retreated)).then_some(NavAction::Back)
    }

    fn refresh_visual(&mut self) {
        let Some(finger) = self
            .fingers
            .iter()
            .find(|finger| Some(finger.slot) == self.primary)
            .copied()
        else {
            return;
        };
        if self.kind != NavKind::Back {
            self.visual = NavVisual::idle();
            return;
        }
        let inward = if self.back_side < 0 {
            (finger.x - finger.x0).max(0.0)
        } else {
            (finger.x0 - finger.x).max(0.0)
        };
        self.back_peak = self.back_peak.max(inward);
        self.visual = NavVisual {
            back_side: self.back_side,
            back_progress: (inward / NAV_BACK_COMMIT).clamp(0.0, 1.0) as f32,
        };
    }
}

fn nav_guard() -> std::sync::MutexGuard<'static, NavGesture> {
    NAV.lock().unwrap_or_else(|err| err.into_inner())
}

fn nav_fingers_empty() -> bool {
    nav_guard().fingers.is_empty()
}

fn nav_slot_withheld(slot: i32) -> bool {
    let gesture = nav_guard();
    gesture.stolen && gesture.primary == Some(slot)
}

fn nav_mark_client() {
    nav_guard().client_dirty = true;
}

fn nav_frame_due() -> bool {
    let mut gesture = nav_guard();
    let due = gesture.client_dirty;
    gesture.client_dirty = false;
    due
}

fn account_step(gesture: &mut NavGesture, step: &NavStep) {
    if step.cancel_client {
        gesture.client_dirty = false;
    } else if step.forward {
        gesture.client_dirty = true;
    }
}

fn nav_local(state: &N9State, pos: Point<f64, Logical>) -> (f64, f64, f64, f64, bool) {
    let rect = output_logical_rect(state);
    let origin = rect.loc.to_f64();
    (
        rect.size.w.max(1) as f64,
        rect.size.h.max(1) as f64,
        pos.x - origin.x,
        pos.y - origin.y,
        protocols::is_locked(state),
    )
}

/// `ime`: палец лёг на экранную клавиатуру (учитывается только для первого пальца).
fn nav_pointer_down(state: &N9State, slot: i32, pos: Point<f64, Logical>, time_ms: u32, ime: bool) -> NavStep {
    let (w, h, x, y, locked) = nav_local(state, pos);
    // Та же проверка, что у начала жеста в композиторе: окно звонка и скрытый
    // предзапуск не крадут палец у клиента (B2).
    let app_shown = shell::overview_gesture_target(state);
    let mut gesture = nav_guard();
    gesture.set_screen(w, h, locked);
    gesture.enabled = gestures_enabled();
    if gesture.fingers.is_empty() {
        gesture.app_shown = app_shown;
        gesture.over_ime = ime;
    }
    let step = gesture.on_down(slot, x, y, time_ms);
    account_step(&mut gesture, &step);
    step
}

/// Жесты с краёв включаются только переменной N9_GESTURES=1 (в тестах всегда включены).
fn gestures_enabled() -> bool {
    if cfg!(test) {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("N9_GESTURES").is_ok_and(|v| v == "1"))
}

fn nav_pointer_motion(state: &N9State, slot: i32, pos: Point<f64, Logical>, time_ms: u32) -> NavStep {
    let (w, h, x, y, locked) = nav_local(state, pos);
    let mut gesture = nav_guard();
    gesture.set_screen(w, h, locked);
    let step = gesture.on_motion(slot, x, y, time_ms);
    account_step(&mut gesture, &step);
    step
}

fn nav_pointer_up(state: &N9State, slot: i32, time_ms: u32) -> NavStep {
    let locked = protocols::is_locked(state);
    let mut gesture = nav_guard();
    gesture.locked = locked;
    let step = gesture.on_up(slot, time_ms);
    account_step(&mut gesture, &step);
    step
}

fn nav_clear(state: &mut N9State) {
    let mut gesture = nav_guard();
    let dirty = gesture.visual != NavVisual::idle();
    let drag = gesture.abort();
    drop(gesture);
    if let Some(drag) = drag {
        apply_drag(state, drag);
    }
    if dirty {
        state.needs_redraw = true;
    }
}

fn apply_nav_step(state: &mut N9State, step: NavStep) {
    if step.dirty {
        state.needs_redraw = true;
    }
    if let Some(drag) = step.drag {
        apply_drag(state, drag);
    }
    if let Some(action) = step.action {
        dispatch_nav(state, action);
    }
}

/// Палец жеста снизу → модель «Задач» композитора. Координаты output-local, dp.
fn apply_drag(state: &mut N9State, drag: NavDrag) {
    match drag {
        NavDrag::Begin { x0, y0, x, y } => {
            if shell::overview_begin_drag(state, x0, y0) {
                shell::overview_drag_move(state, x, y);
            }
        }
        NavDrag::Move { x, y } => shell::overview_drag_move(state, x, y),
        NavDrag::Release { vx, vy, paused } => {
            tracing::info!(vx, vy, paused, "nav bottom release");
            shell::overview_drag_release(state, vx, vy, paused);
        }
        NavDrag::Cancel => shell::overview_drag_cancel(state),
    }
}

fn dispatch_nav(state: &mut N9State, action: NavAction) {
    match action {
        NavAction::Back => {
            tracing::info!("nav back");
            if shell::overview_active(state) {
                // «Назад» в задачах = закрыть их (в окно или домой).
                shell::overview_show(state, false);
                return;
            }
            nav_back(state);
        }
        NavAction::ImeHome => {
            tracing::info!("nav home over keyboard");
            crate::input::dismiss_input_method(state);
            shell_home(state);
        }
    }
}

/// Оболочке: показать домашний экран (после жеста «Домой» в композиторе).
pub(crate) fn shell_home(state: &mut N9State) {
    #[cfg(test)]
    {
        let _ = state;
        SHELL_HOME_CALLS.with(|calls| calls.set(calls.get() + 1));
    }
    #[cfg(not(test))]
    bus_job(state, BusJob::Shell("Home"));
}

#[cfg(test)]
thread_local! {
    /// Тесты не ходят на настоящую сессионную шину ПК: считаем вызовы «Домой».
    static SHELL_HOME_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn nav_prev(state: &mut N9State) {
    let windows = shell::ftm_windows(state);
    let non_min: Vec<_> = windows.iter().filter(|win| !win.minimized).collect();
    if non_min.len() < 2 {
        return;
    }
    let prev = &non_min[non_min.len() - 2];
    shell::ftm_activate(state, &prev.surface);
}

fn nav_back(state: &mut N9State) {
    // Neighbor publishes this from `text.rs` via `input/mod.rs`.
    if crate::input::dismiss_input_method(state) {
        return;
    }
    // Ответ придёт из потока шины: `false` вернёт нас в цикл за Escape.
    if !bus_job(state, BusJob::Back) {
        send_escape(state);
    }
}

fn send_escape(state: &mut N9State) {
    let keycode = Keycode::new(KEY_ESC + 8);
    let time = smithay::backend::input::InputTime::now();
    forward_key(
        state,
        keycode,
        KeyState::Pressed,
        time,
        KeyboardSource::MAIN,
        false,
        false,
    );
    forward_key(
        state,
        keycode,
        KeyState::Released,
        time,
        KeyboardSource::MAIN,
        false,
        false,
    );
}

/// Вызовы `org.n9.Shell1` идут из отдельного потока: блокирующий D-Bus вызов в главном
/// потоке композитора (оболочка занята или мертва) заморозил бы кадры и ввод.
enum BusJob {
    Shell(&'static str),
    /// `Back()`; ответ `false` или недоступная шина = нужен Escape.
    Back,
}

struct NavBus {
    jobs: std::sync::mpsc::Sender<BusJob>,
}

static NAV_BUS: std::sync::OnceLock<NavBus> = std::sync::OnceLock::new();

fn nav_bus(state: &N9State) -> Option<&'static NavBus> {
    if let Some(bus) = NAV_BUS.get() {
        return Some(bus);
    }
    let (escape_tx, escape_rx) = smithay::reexports::calloop::channel::channel::<()>();
    if state
        .loop_handle
        .insert_source(escape_rx, |event, _, state: &mut N9State| {
            if matches!(event, smithay::reexports::calloop::channel::Event::Msg(())) {
                send_escape(state);
            }
        })
        .is_err()
    {
        return None;
    }
    let (jobs, rx) = std::sync::mpsc::channel::<BusJob>();
    let spawned = std::thread::Builder::new()
        .name("n9-nav-bus".into())
        .spawn(move || {
            for job in rx {
                match job {
                    BusJob::Shell(method) => dbus_shell(method),
                    BusJob::Back => {
                        if !dbus_back() {
                            let _ = escape_tx.send(());
                        }
                    }
                }
            }
        });
    if spawned.is_err() {
        return None;
    }
    let _ = NAV_BUS.set(NavBus { jobs });
    NAV_BUS.get()
}

fn bus_job(state: &N9State, job: BusJob) -> bool {
    nav_bus(state).is_some_and(|bus| bus.jobs.send(job).is_ok())
}

fn dbus_shell(method: &str) {
    let Some(result) = with_shell_bus(|conn| {
        conn.call_method(Some(SHELL_DEST), SHELL_PATH, Some(SHELL_IFACE), method, &())
    }) else {
        tracing::debug!(method, "nav dbus skipped, no session bus");
        return;
    };
    if let Err(err) = result {
        tracing::debug!(method, ?err, "nav dbus call failed");
    }
}

fn dbus_back() -> bool {
    let Some(result) = with_shell_bus(|conn| {
        conn.call_method(Some(SHELL_DEST), SHELL_PATH, Some(SHELL_IFACE), "Back", &())
    }) else {
        tracing::debug!("no session bus for Shell1.Back");
        return false;
    };
    match result {
        Ok(msg) => msg.body().deserialize::<bool>().unwrap_or(false),
        Err(err) => {
            tracing::debug!(?err, "Shell1.Back failed");
            false
        }
    }
}

fn with_shell_bus<T>(f: impl FnOnce(&zbus::blocking::Connection) -> T) -> Option<T> {
    static BUS: Mutex<Option<Option<zbus::blocking::Connection>>> = Mutex::new(None);
    let mut slot = BUS.lock().unwrap_or_else(|err| err.into_inner());
    if slot.is_none() {
        *slot = Some(match zbus::blocking::Connection::session() {
            Ok(conn) => Some(conn),
            Err(err) => {
                tracing::debug!(?err, "no session bus for nav");
                None
            }
        });
    }
    match slot.as_ref() {
        Some(Some(conn)) => Some(f(conn)),
        _ => None,
    }
}

/// Current back chevron. `N9_NAV_PREVIEW=back-left|back-right` shows it with no touch.
#[allow(dead_code)] // re-exported from input/mod.rs
pub fn nav_visual() -> NavVisual {
    let gesture = nav_guard();
    preview_visual(gesture.visual)
}

fn preview_visual(live: NavVisual) -> NavVisual {
    match std::env::var("N9_NAV_PREVIEW").ok().as_deref() {
        Some("back-left") => NavVisual {
            back_side: -1,
            back_progress: 1.0,
        },
        Some("back-right") => NavVisual {
            back_side: 1,
            back_progress: 1.0,
        },
        _ => live,
    }
}

/// Back chevron into an RGBA buffer, top to bottom. Alpha follows `back_progress`.
#[allow(dead_code)] // called from render::draw_frame by the lead
pub fn paint_nav_hint(rgba: &mut [u8], width: u32, height: u32, output_scale: f64) {
    let visual = nav_visual();
    paint_chevron(rgba, width, height, output_scale, visual.back_side, visual.back_progress);
}

fn paint_chevron(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    output_scale: f64,
    side: i8,
    progress: f32,
) {
    if side == 0 || progress <= 0.0 || width == 0 || height == 0 {
        return;
    }
    let pixels = (width as usize).saturating_mul(height as usize);
    if rgba.len() < pixels.saturating_mul(4) {
        return;
    }
    let scale = if output_scale.is_finite() && output_scale > 0.0 {
        output_scale
    } else {
        1.0
    };
    let inset = 12.0 * scale;
    let half = 12.0 * scale;
    let depth = 12.0 * scale;
    let stroke = (2.25 * scale).max(1.0);
    let cy = f64::from(height) * 0.5;
    let (tip_x, arm_x) = if side < 0 {
        (inset, inset + depth)
    } else {
        (f64::from(width) - inset, f64::from(width) - inset - depth)
    };
    let pad = stroke + 2.0;
    let min_x = (tip_x.min(arm_x) - pad).floor().max(0.0) as u32;
    let max_x = (tip_x.max(arm_x) + pad).ceil().min(f64::from(width)) as u32;
    let min_y = (cy - half - pad).floor().max(0.0) as u32;
    let max_y = (cy + half + pad).ceil().min(f64::from(height)) as u32;
    let progress = f64::from(progress.clamp(0.0, 1.0));
    for y in min_y..max_y {
        for x in min_x..max_x {
            let px = f64::from(x) + 0.5;
            let py = f64::from(y) + 0.5;
            let d = dist_seg(px, py, tip_x, cy, arm_x, cy - half)
                .min(dist_seg(px, py, tip_x, cy, arm_x, cy + half));
            let cov = (stroke * 0.5 + 0.75 - d).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            blend_pixel(rgba, width, x, y, cov * progress);
        }
    }
}

fn dist_seg(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let abx = bx - ax;
    let aby = by - ay;
    let ab2 = abx * abx + aby * aby;
    let t = if ab2 <= f64::EPSILON {
        0.0
    } else {
        (((px - ax) * abx + (py - ay) * aby) / ab2).clamp(0.0, 1.0)
    };
    let dx = px - (ax + abx * t);
    let dy = py - (ay + aby * t);
    (dx * dx + dy * dy).sqrt()
}

fn blend_pixel(rgba: &mut [u8], width: u32, x: u32, y: u32, sa: f64) {
    let i = ((y as usize) * (width as usize) + (x as usize)) * 4;
    if i + 3 >= rgba.len() {
        return;
    }
    let inv = 1.0 - sa;
    rgba[i] = blend_chan(0xe3, rgba[i], sa, inv);
    rgba[i + 1] = blend_chan(0xe2, rgba[i + 1], sa, inv);
    rgba[i + 2] = blend_chan(0xe6, rgba[i + 2], sa, inv);
    rgba[i + 3] = blend_chan(0xff, rgba[i + 3], sa, inv);
}

fn blend_chan(src: u8, dst: u8, sa: f64, inv: f64) -> u8 {
    (f64::from(src) * sa + f64::from(dst) * inv).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod dark_touch_tests {
    use super::DarkTouch;

    #[test]
    fn dark_touch_is_dropped_whole() {
        let mut d = DarkTouch::default();
        assert!(d.down(true, 0));
        assert!(d.frame(true));
        // экран включили кнопкой, палец всё ещё лежит: его движение и подъём не клиенту
        assert!(d.motion(false, 0));
        assert!(d.frame(false));
        assert!(d.up(false, 0));
        assert!(d.frame(false));
        // следующее касание при включённом экране проходит
        assert!(!d.down(false, 0));
        assert!(!d.frame(false));
        assert!(!d.up(false, 0));
    }

    #[test]
    fn lit_touch_passes_and_dark_drops_everything() {
        let mut d = DarkTouch::default();
        assert!(!d.down(false, 1));
        assert!(!d.motion(false, 1));
        assert!(!d.frame(false));
        // в темноте любое событие любого слота отбрасывается
        assert!(d.motion(true, 1));
        assert!(d.up(true, 1));
        assert!(d.frame(true));
    }

    #[test]
    fn stale_dark_slot_does_not_eat_lit_touch() {
        let mut d = DarkTouch::default();
        // палец в темноте, его up потерялся, экран включили
        assert!(d.down(true, 2));
        assert!(!d.down(false, 2));
        assert!(!d.motion(false, 2));
        assert!(!d.up(false, 2));
        assert!(!d.frame(false));
        // в темноте повторный down того же слота по-прежнему отбрасывается
        assert!(d.down(true, 4));
        assert!(d.down(true, 4));
    }

    #[test]
    fn frame_goes_out_if_any_event_passed() {
        let mut d = DarkTouch::default();
        assert!(d.down(true, 0));
        assert!(d.frame(true));
        // экран включили: в одном кадре живой палец и тёмный, тёмный последним
        assert!(!d.down(false, 1));
        assert!(d.motion(false, 0));
        assert!(!d.frame(false));
        // следующий кадр только с тёмным пальцем — без frame
        assert!(d.motion(false, 0));
        assert!(d.frame(false));
        // и наоборот: тёмный первым, живой последним
        assert!(d.motion(false, 0));
        assert!(!d.motion(false, 1));
        assert!(!d.frame(false));
    }

    #[test]
    fn second_finger_after_wake_is_separate() {
        let mut d = DarkTouch::default();
        assert!(d.down(true, 0));
        assert!(!d.down(false, 1));
        assert!(!d.motion(false, 1));
        assert!(d.motion(false, 0));
        assert!(d.up(false, 0));
        assert!(!d.up(false, 1));
        d.down(true, 3);
        d.clear();
        assert!(!d.motion(false, 3));
    }
}

#[cfg(test)]
mod nav_tests {
    //! Машина краёв: кому палец, когда отбирать, что сообщить модели «Задач».
    //! Решение «домой / задачи / соседнее окно» проверяется в `shell::overview`.
    use super::*;

    const W: f64 = 393.0;
    const H: f64 = 816.0;

    fn phone() -> NavGesture {
        NavGesture::new(W, H, false)
    }

    fn swipe(g: &mut NavGesture, x0: f64, y0: f64, x1: f64, y1: f64) -> (NavStep, NavStep) {
        g.on_down(0, x0, y0, 0);
        let m = g.on_motion(0, x1, y1, 40);
        let u = g.on_up(0, 60);
        (m, u)
    }

    #[test]
    fn swipe_up_begins_drag_moves_and_releases() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        let m = g.on_motion(0, 200.0, H - 40.0, 20);
        assert!(m.cancel_client && !m.forward);
        assert_eq!(
            m.drag,
            Some(NavDrag::Begin {
                x0: 200.0,
                y0: H - 3.0,
                x: 200.0,
                y: H - 40.0
            })
        );
        let m2 = g.on_motion(0, 205.0, H - 120.0, 40);
        assert!(!m2.forward);
        assert_eq!(m2.drag, Some(NavDrag::Move { x: 205.0, y: H - 120.0 }));
        let u = g.on_up(0, 50);
        assert!(!u.forward);
        match u.drag {
            Some(NavDrag::Release { vy, paused, .. }) => {
                assert!(vy < -1000.0, "быстро вверх: {vy}");
                assert!(!paused);
            }
            other => panic!("ждали Release, получили {other:?}"),
        }
        assert_eq!(g.kind, NavKind::Idle);
    }

    #[test]
    fn rest_before_release_is_paused_with_zero_speed() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        g.on_motion(0, 200.0, H - 150.0, 40);
        // libinput молчит, пока палец лежит
        let u = g.on_up(0, 400);
        assert_eq!(
            u.drag,
            Some(NavDrag::Release {
                vx: 0.0,
                vy: 0.0,
                paused: true
            })
        );
    }

    #[test]
    fn slow_creep_is_not_paused() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        let mut t = 0;
        let mut y = H - 3.0;
        while y > H - 200.0 {
            t += 40;
            y -= 4.0; // 100 dp/с
            g.on_motion(0, 200.0, y, t);
        }
        match g.on_up(0, t + 10).drag {
            Some(NavDrag::Release { paused, vy, .. }) => {
                assert!(!paused);
                assert!(vy < -50.0 && vy > -200.0, "{vy}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn along_bottom_either_way_is_bottom_drag() {
        for dx in [-60.0, 60.0] {
            let mut g = phone();
            let (m, u) = swipe(&mut g, 200.0, H - 3.0, 200.0 + dx, H - 5.0);
            assert!(matches!(m.drag, Some(NavDrag::Begin { .. })), "dx={dx}");
            assert!(matches!(u.drag, Some(NavDrag::Release { .. })), "dx={dx}");
        }
    }

    #[test]
    fn down_along_edge_goes_to_client() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 25.0, 0);
        let m = g.on_motion(0, 201.0, H - 5.0, 20);
        assert!(m.forward && !m.cancel_client && m.drag.is_none());
    }

    #[test]
    fn bottom_swipe_on_home_goes_to_shell() {
        let mut g = phone();
        g.app_shown = false;
        let (m, u) = swipe(&mut g, 196.0, H - 6.0, 196.0, 700.0);
        assert!(m.forward && !m.cancel_client, "без окна свайп снизу — оболочке (меню приложений)");
        assert!(m.drag.is_none() && u.drag.is_none());
        assert!(u.forward && u.action.is_none());
    }

    #[test]
    fn second_finger_cancels_drag_and_stays_swallowed() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        g.on_motion(0, 200.0, H - 60.0, 20);
        let extra = g.on_down(1, 40.0, 40.0, 30);
        assert!(extra.forward);
        assert_eq!(extra.drag, Some(NavDrag::Cancel));
        let later = g.on_motion(0, 200.0, H - 90.0, 40);
        assert!(!later.forward && later.drag.is_none());
        let up = g.on_up(0, 50);
        assert!(!up.forward && up.drag.is_none());
    }

    #[test]
    fn second_finger_before_commit_never_drags() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        let extra = g.on_down(1, 180.0, H - 10.0, 10);
        assert!(extra.forward && extra.drag.is_none());
        let m = g.on_motion(0, 200.0, 700.0, 30);
        assert!(m.forward && !m.cancel_client && m.drag.is_none());
        let up = g.on_up(0, 40);
        assert!(up.forward && up.drag.is_none());
    }

    #[test]
    fn lock_mid_drag_cancels_and_frees_lock_taps() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        g.on_motion(0, 200.0, H - 60.0, 30);
        g.set_screen(W, H, true);
        let up = g.on_up(0, 50);
        assert!(!up.forward, "уже отобранный палец клиенту не отдаётся");
        assert_eq!(up.drag, Some(NavDrag::Cancel));
        let down = g.on_down(0, 100.0, 500.0, 100);
        let motion = g.on_motion(0, 101.0, 501.0, 110);
        let up = g.on_up(0, 120);
        assert!(down.forward && motion.forward && up.forward);
    }

    #[test]
    fn lock_does_not_intercept() {
        let mut g = NavGesture::new(W, H, true);
        let down = g.on_down(0, 200.0, H - 3.0, 0);
        let motion = g.on_motion(0, 200.0, 700.0, 30);
        let up = g.on_up(0, 50);
        assert!(down.forward && motion.forward && up.forward);
        assert!(motion.drag.is_none() && up.drag.is_none());
    }

    #[test]
    fn abort_reports_cancel_only_while_dragging() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        assert_eq!(g.abort(), None);
        g.on_down(0, 200.0, H - 3.0, 0);
        g.on_motion(0, 200.0, H - 60.0, 30);
        assert_eq!(g.abort(), Some(NavDrag::Cancel));
        assert_eq!(g.kind, NavKind::Idle);
        assert!(g.fingers.is_empty());
    }

    #[test]
    fn tap_in_zone_is_not_a_gesture() {
        let mut g = phone();
        let down = g.on_down(0, 10.0, 400.0, 0);
        let motion = g.on_motion(0, 14.0, 403.0, 20);
        let up = g.on_up(0, 40);
        assert!(down.forward && motion.forward && up.forward);
        assert!(!motion.cancel_client);
        assert!(up.action.is_none() && up.drag.is_none());
    }

    #[test]
    fn bottom_zone_boundary() {
        let mut g = phone();
        assert_eq!(NAV_BOTTOM, 28.0);
        assert!(g.in_zone(200.0, H - 27.9));
        assert!(!g.in_zone(200.0, H - 28.1));
        assert!(!g.in_zone(200.0, 400.0));
        let (m, u) = swipe(&mut g, 200.0, H - NAV_BOTTOM - 0.1, 200.0, 600.0);
        assert!(m.forward && m.drag.is_none());
        assert!(u.forward, "вне зоны палец целиком клиенту");
    }

    #[test]
    fn side_zone_boundary() {
        let g = phone();
        assert!(g.in_zone(NAV_SIDE, 400.0));
        assert!(!g.in_zone(NAV_SIDE + 0.1, 400.0));
        assert!(g.in_zone(W - NAV_SIDE, 400.0));
        assert!(!g.in_zone(W - NAV_SIDE - 0.1, 400.0));
    }

    #[test]
    fn left_and_right_edge_inward_is_back() {
        let mut g = phone();
        g.on_down(0, 5.0, 400.0, 0);
        let m = g.on_motion(0, 40.0, 404.0, 40);
        assert!(m.cancel_client && m.drag.is_none());
        assert_eq!(g.visual().back_side, -1);
        assert!(g.visual().back_progress > 0.9);
        let up = g.on_up(0, 60);
        assert_eq!(up.action, Some(NavAction::Back));
        assert_eq!(g.visual().back_progress, 0.0);
        let mut g = phone();
        g.on_down(0, 388.0, 400.0, 0);
        g.on_motion(0, 340.0, 398.0, 40);
        assert_eq!(g.visual().back_side, 1);
        assert_eq!(g.on_up(0, 70).action, Some(NavAction::Back));
    }

    #[test]
    fn bottom_corner_up_is_drag_horizontal_is_back() {
        let mut g = phone();
        let (m, _) = swipe(&mut g, 5.0, H - 3.0, 8.0, H - 90.0);
        assert!(matches!(m.drag, Some(NavDrag::Begin { .. })));
        let mut g = phone();
        let (_, u) = swipe(&mut g, 5.0, H - 3.0, 120.0, H - 10.0);
        assert_eq!(u.action, Some(NavAction::Back));
    }

    #[test]
    fn vertical_edge_drag_is_not_back() {
        let mut g = phone();
        let (m, u) = swipe(&mut g, 5.0, 400.0, 8.0, 430.0);
        assert!(m.forward && !m.cancel_client);
        assert_eq!(u.action, None);
    }

    #[test]
    fn outward_edge_swipe_is_not_back() {
        let mut g = phone();
        let (m, u) = swipe(&mut g, 10.0, 400.0, 2.0, 400.0);
        assert!(m.forward && !m.cancel_client);
        assert_eq!(u.action, None);
    }

    #[test]
    fn back_threshold_fling_and_retreat() {
        let slow = |x0: f64, sign: f64, d: f64| {
            let mut g = phone();
            g.on_down(0, x0, 400.0, 0);
            g.on_motion(0, x0 + sign * d, 400.0, (d * 20.0) as u32);
            g.on_up(0, (d * 20.0) as u32 + 20).action
        };
        assert_eq!(slow(3.0, 1.0, NAV_BACK_COMMIT - 0.5), None);
        assert_eq!(slow(3.0, 1.0, NAV_BACK_COMMIT + 0.5), Some(NavAction::Back));
        assert_eq!(slow(W - 3.0, -1.0, NAV_BACK_COMMIT + 0.5), Some(NavAction::Back));
        // бросок с коротким путём
        let mut g = phone();
        g.on_down(0, 3.0, 400.0, 0);
        g.on_motion(0, 9.0, 400.0, 8);
        g.on_motion(0, 17.0, 400.0, 16);
        assert_eq!(g.on_up(0, 24).action, Some(NavAction::Back));
        // откат к краю отменяет
        let mut g = phone();
        g.on_down(0, 3.0, 400.0, 0);
        g.on_motion(0, 60.0, 400.0, 400);
        g.on_motion(0, 22.0, 400.0, 800);
        assert_eq!(g.on_up(0, 1000).action, None);
    }

    #[test]
    fn back_not_taken_on_home_screen() {
        let mut g = phone();
        g.app_shown = false;
        let (m, u) = swipe(&mut g, 4.0, 400.0, 60.0, 402.0);
        assert!(m.forward && !m.cancel_client, "листание страниц оболочки от края");
        assert!(u.forward && u.action.is_none());
    }

    #[test]
    fn reclass_wobbly_start_then_up_begins_drag() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        // вниз-вбок на первых 8 dp: пока клиенту
        let m1 = g.on_motion(0, 205.0, H + 4.0, 10);
        assert!(m1.forward && !m1.cancel_client);
        let m2 = g.on_motion(0, 206.0, H - 40.0, 30);
        assert!(!m2.forward && m2.cancel_client);
        assert_eq!((m2.prime_x, m2.prime_y), (205.0, H + 4.0));
        assert!(matches!(m2.drag, Some(NavDrag::Begin { .. })));
        assert!(!g.on_motion(0, 209.0, H - 70.0, 40).forward);
        let up = g.on_up(0, 50);
        assert!(!up.forward && matches!(up.drag, Some(NavDrag::Release { .. })));
    }

    #[test]
    fn reclass_wobbly_edge_start_then_inward_becomes_back() {
        let mut g = phone();
        g.on_down(0, 4.0, 400.0, 0);
        assert!(g.on_motion(0, 5.0, 410.0, 10).forward);
        let m = g.on_motion(0, 40.0, 414.0, 40);
        assert!(m.cancel_client && !m.forward);
        assert_eq!(g.visual().back_side, -1);
        assert_eq!(g.on_up(0, 60).action, Some(NavAction::Back));
    }

    #[test]
    fn reclass_gives_up_after_time() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 25.0, 0);
        assert!(g.on_motion(0, 201.0, H - 15.0, 100).forward);
        let m = g.on_motion(0, 202.0, H - 60.0, NAV_RECLASS_MS + 50);
        assert!(m.forward && !m.cancel_client && m.drag.is_none());
    }

    #[test]
    fn two_fingers_down_together_never_gesture() {
        let mut g = phone();
        g.on_down(0, 5.0, 400.0, 0);
        g.on_down(1, 388.0, 400.0, 1);
        let m0 = g.on_motion(0, 120.0, 400.0, 30);
        let m1 = g.on_motion(1, 270.0, 400.0, 30);
        assert!(m0.forward && m1.forward);
        assert!(!m0.cancel_client && !m1.cancel_client);
        assert_eq!(g.on_up(0, 50).action, None);
        assert_eq!(g.on_up(1, 52).action, None);
    }

    #[test]
    fn machine_resets_after_multitouch_and_next_gesture_works() {
        let mut g = phone();
        g.on_down(0, 200.0, 400.0, 0);
        g.on_down(1, 220.0, 400.0, 5);
        g.on_up(1, 20);
        g.on_up(0, 30);
        assert_eq!(g.kind, NavKind::Idle);
        let (_, u) = swipe(&mut g, 200.0, H - 3.0, 200.0, H - 120.0);
        assert!(matches!(u.drag, Some(NavDrag::Release { .. })));
    }

    #[test]
    fn same_slot_down_twice_is_ignored() {
        let mut g = phone();
        g.on_down(0, 200.0, H - 3.0, 0);
        let again = g.on_down(0, 10.0, 10.0, 5);
        assert!(again.forward);
        assert_eq!(g.kind, NavKind::Undecided);
    }

    #[test]
    fn screen_size_change_moves_zones() {
        let mut g = phone();
        g.set_screen(W, 851.0, false);
        assert!(g.in_zone(200.0, 830.0));
        assert!(!g.in_zone(200.0, 780.0));
    }

    fn over_keyboard(app_shown: bool) -> NavGesture {
        let mut g = phone();
        g.app_shown = app_shown;
        g.over_ime = true;
        g
    }

    #[test]
    fn keyboard_space_swipe_along_bottom_stays_with_keyboard() {
        let mut g = over_keyboard(true);
        let (m, u) = swipe(&mut g, 150.0, H - 6.0, 230.0, H - 9.0);
        assert!(m.forward && !m.cancel_client && m.drag.is_none());
        assert!(u.forward && u.action.is_none() && u.drag.is_none());
        // Без клавиатуры тот же сдвиг — соседнее окно.
        let mut g = phone();
        let (m, _) = swipe(&mut g, 150.0, H - 6.0, 230.0, H - 9.0);
        assert!(matches!(m.drag, Some(NavDrag::Begin { .. })));
    }

    #[test]
    fn keyboard_tap_drift_up_is_a_key_press() {
        // Быстрый набор в нижнем ряду: палец уезжает вверх на 12 dp.
        let mut g = over_keyboard(true);
        let (m, u) = swipe(&mut g, 200.0, H - 10.0, 200.0, H - 22.0);
        assert!(m.forward && !m.cancel_client);
        assert!(u.forward && u.action.is_none() && u.drag.is_none());
        // Тап у самого края по клавише «Q»/«A» не съедается.
        let mut g = over_keyboard(true);
        let (m, u) = swipe(&mut g, 3.0, H - 200.0, 6.0, H - 198.0);
        assert!(m.forward && u.forward && u.action.is_none());
    }

    #[test]
    fn keyboard_swipe_up_with_app_drives_tasks() {
        let mut g = over_keyboard(true);
        let (m, u) = swipe(&mut g, 200.0, H - 6.0, 200.0, H - 80.0);
        assert!(m.cancel_client && !m.forward);
        assert!(matches!(m.drag, Some(NavDrag::Begin { .. })));
        assert!(matches!(u.drag, Some(NavDrag::Release { .. })));
        assert!(!u.forward);
    }

    #[test]
    fn keyboard_swipe_up_without_app_hides_keyboard() {
        let mut g = over_keyboard(false);
        let (m, u) = swipe(&mut g, 200.0, H - 4.0, 200.0, H - 150.0);
        assert!(m.cancel_client && m.drag.is_none());
        assert_eq!(u.action, Some(NavAction::ImeHome));
        assert!(!u.forward);
        // Чуть приподнял и медленно отпустил — ничего.
        let mut g = over_keyboard(false);
        g.on_down(0, 200.0, H - 4.0, 0);
        g.on_motion(0, 200.0, H - 30.0, 300);
        assert_eq!(g.on_up(0, 600).action, None);
        // Без клавиатуры на домашнем экране свайп снизу — оболочке.
        let mut g = phone();
        g.app_shown = false;
        let (m, u) = swipe(&mut g, 200.0, H - 4.0, 200.0, H - 150.0);
        assert!(m.forward && u.forward && u.action.is_none());
    }

    #[test]
    fn keyboard_side_back_works_without_app() {
        let mut g = over_keyboard(false);
        let (m, u) = swipe(&mut g, 4.0, H - 200.0, 60.0, H - 198.0);
        assert!(m.cancel_client);
        assert_eq!(u.action, Some(NavAction::Back));
        let mut g = over_keyboard(false);
        let (_, u) = swipe(&mut g, W - 4.0, H - 200.0, W - 60.0, H - 198.0);
        assert_eq!(u.action, Some(NavAction::Back));
    }

    #[test]
    fn preview_back_chevron_paints() {
        struct ClearPreview;
        impl Drop for ClearPreview {
            fn drop(&mut self) {
                std::env::remove_var("N9_NAV_PREVIEW");
            }
        }
        let _clear = ClearPreview;
        std::env::set_var("N9_NAV_PREVIEW", "back-left");
        let mut buf = vec![0u8; 80 * 160 * 4];
        paint_nav_hint(&mut buf, 80, 160, 2.0);
        assert!(buf.iter().any(|b| *b != 0), "chevron should paint");
        std::env::set_var("N9_NAV_PREVIEW", "back-right");
        assert_eq!(nav_visual().back_side, 1);
    }
}

#[cfg(test)]
mod nav_live_tests {
    //! Жесты над экранной клавиатурой на живом `N9State` (headless, без бэкенда):
    //! весь путь touch_down → PerFingerDownGrab → dispatch_nav.
    use super::*;
    use smithay::backend::input::{InputTime, TouchSlot};

    fn test_state() -> N9State {
        use clap::Parser;
        use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
        if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
            let dir = std::env::temp_dir().join(format!("n9-comp-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            // SAFETY: тест с состоянием, до любых потоков композитора.
            unsafe { std::env::set_var("XDG_RUNTIME_DIR", dir) };
        }
        let event_loop: &'static EventLoop<'static, N9State> =
            Box::leak(Box::new(EventLoop::try_new().unwrap()));
        let display = Display::new().unwrap();
        let cli = crate::state::Cli::parse_from(["n9-comp", "--headless"]);
        N9State::new(event_loop.handle(), event_loop.get_signal(), display, cli)
    }

    /// Один палец по точкам (dp, output-local) с шагом 16 мс; палец лёг на клавиатуру.
    fn finger_on_keyboard(state: &mut N9State, t0: u32, pts: &[(f64, f64)]) {
        let origin = output_logical_rect(state).loc.to_f64();
        let at = |p: (f64, f64)| Point::from((p.0 + origin.x, p.1 + origin.y));
        let slot = TouchSlot::from(Some(0u32));
        touch_down_on(state, slot, at(pts[0]), InputTime::from_millis(t0), None, true);
        touch_frame(state);
        let mut t = t0;
        for p in &pts[1..] {
            t += 16;
            touch_motion_at(state, slot, at(*p), InputTime::from_millis(t));
            touch_frame(state);
        }
        touch_up_at(state, slot, InputTime::from_millis(t + 8));
        touch_frame(state);
    }

    fn home_calls() -> usize {
        SHELL_HOME_CALLS.with(|calls| calls.get())
    }

    #[test]
    fn touches_are_ignored_while_dark() {
        let mut state = test_state();
        crate::protocols::request_dpms(&mut state, false);
        let origin = output_logical_rect(&state).loc.to_f64();
        let (_, h, _, _, _) = nav_local(&state, Point::from((0.0, 0.0)));
        let slot = TouchSlot::from(Some(5u32));
        // свайп от нижнего края: при включённом экране это «Домой»/«Задачи»
        // (общий `nav` тут не смотрим: соседний живой тест крутит его параллельно)
        touch_down_at(&mut state, slot, Point::from((origin.x + 200.0, origin.y + h - 3.0)), InputTime::from_millis(10));
        assert_eq!(state.input_hub.dark_touch.slots, vec![5]);
        touch_motion_at(&mut state, slot, Point::from((origin.x + 200.0, origin.y + h - 300.0)), InputTime::from_millis(40));
        touch_up_at(&mut state, slot, InputTime::from_millis(60));
        assert!(state.input_hub.dark_touch.slots.is_empty());
        assert!(!shell::overview_active(&state));
        assert!(!state.input_hub.pointer_shown);
        crate::protocols::request_dpms(&mut state, true);
        assert!(!state.input_hub.dark_touch.motion(false, 5));
    }

    #[test]
    fn gestures_over_keyboard_on_live_state() {
        let mut state = test_state();
        let (w, h, _, _, _) = nav_local(&state, Point::from((0.0, 0.0)));
        assert!(shell::ftm_windows(&state).iter().all(|win| win.minimized));
        state.input_hub.im_active = true;
        let home0 = home_calls();

        // Тап по клавише у левого края: клавиатуре, ничего не прячется.
        finger_on_keyboard(&mut state, 1000, &[(5.0, h - 200.0), (7.0, h - 199.0)]);
        assert!(state.input_hub.im_active);
        assert!(nav_fingers_empty());

        // Пробел вдоль нижнего края: курсор клавиатуры, не «Задачи» и не «Домой».
        finger_on_keyboard(
            &mut state,
            2000,
            &[(150.0, h - 6.0), (175.0, h - 7.0), (205.0, h - 8.0), (240.0, h - 9.0)],
        );
        assert!(state.input_hub.im_active);
        assert_eq!(home_calls(), home0);
        assert!(!shell::overview_active(&state));

        // Быстрый набор в нижнем ряду, палец уехал вверх на 12 dp: нажатие.
        finger_on_keyboard(&mut state, 3000, &[(200.0, h - 10.0), (200.0, h - 16.0), (200.0, h - 22.0)]);
        assert!(state.input_hub.im_active);
        assert_eq!(home_calls(), home0);

        // «Назад» от левого края над клавиатурой: сначала прячет клавиатуру.
        finger_on_keyboard(
            &mut state,
            4000,
            &[(4.0, h - 200.0), (20.0, h - 200.0), (45.0, h - 199.0), (80.0, h - 198.0)],
        );
        assert!(!state.input_hub.im_active, "back must hide the keyboard first");
        assert_eq!(home_calls(), home0);

        // Справа тоже.
        state.input_hub.im_active = true;
        finger_on_keyboard(
            &mut state,
            5000,
            &[(w - 4.0, h - 300.0), (w - 25.0, h - 300.0), (w - 60.0, h - 301.0)],
        );
        assert!(!state.input_hub.im_active);

        // Свайп вверх от нижнего края по клавиатуре (окна нет): спрятать и домой.
        state.input_hub.im_active = true;
        finger_on_keyboard(
            &mut state,
            6000,
            &[(196.0, h - 4.0), (196.0, h - 40.0), (196.0, h - 110.0), (196.0, h - 200.0)],
        );
        assert!(!state.input_hub.im_active);
        assert_eq!(home_calls(), home0 + 1);
        assert!(nav_fingers_empty());
        assert!(!nav_slot_withheld(0));
    }
}
