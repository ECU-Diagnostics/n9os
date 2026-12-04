//! `zwp_input_method_v1` for clients that do not speak v2.
//!
//! One bound client. When text-input-v3 activates, that client gets a new
//! context. `commit_string` and `preedit_string` go through
//! [`TextInputHandle`], the same object input-method v2 writes. A `keysym`
//! that is text uses `commit_string` too; a non-character keysym is a
//! `wl_keyboard` key on the focused surface.

use std::sync::{Arc, Mutex};

use smithay::{
    backend::input::{InputTime, KeyState, Keycode},
    input::{
        Seat,
        keyboard::{self, FilterResult, Keysym, KeyboardSource},
    },
    reexports::{
        wayland_protocols::wp::{
            input_method::zv1::server::{
                zwp_input_method_context_v1::{self, ZwpInputMethodContextV1},
                zwp_input_method_v1::{self, ZwpInputMethodV1},
            },
            text_input::zv3::server::zwp_text_input_v3::{ContentHint, ContentPurpose},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource,
            backend::ClientId,
            protocol::wl_keyboard::{self, WlKeyboard},
        },
    },
    utils::SERIAL_COUNTER,
    wayland::{Dispatch2, GlobalDispatch2, input_method::InputMethodSeat, text_input::TextInputSeat},
};

use crate::state::N9State;

const VERSION: u32 = 1;

#[derive(Clone, Default)]
struct ImV1Handle {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    bound: Option<ZwpInputMethodV1>,
    context: Option<ZwpInputMethodContextV1>,
    preedit_cursor: Option<i32>,
    preedit_text: String,
    pending_delete: Option<(u32, u32)>,
}

struct ImV1Global {
    handle: ImV1Handle,
}

struct MethodData {
    handle: ImV1Handle,
}

struct CtxData {
    handle: ImV1Handle,
}

struct KbData;

pub(super) fn advertise(seat: &Seat<N9State>, dh: &DisplayHandle) {
    let handle = ImV1Handle::default();
    seat.user_data().insert_if_missing(|| handle.clone());
    let handle = seat
        .user_data()
        .get::<ImV1Handle>()
        .cloned()
        .unwrap_or(handle);
    let _ = dh.create_global::<N9State, ZwpInputMethodV1, ImV1Global>(VERSION, ImV1Global { handle });
}

pub(super) fn on_text_input_activated(
    state: &mut N9State,
    content_type: Option<(ContentHint, ContentPurpose)>,
) {
    let hint = content_type.map(|(hint, purpose)| (hint.bits(), u32::from(purpose)));
    open_context(state, hint);
}

pub(super) fn on_keyboard_focus_changed(state: &mut N9State) {
    deactivate(state);
}

pub(super) fn has_context(state: &N9State) -> bool {
    seat_handle(state).is_some_and(|handle| {
        handle
            .inner
            .lock()
            .unwrap()
            .context
            .as_ref()
            .is_some_and(|ctx| ctx.is_alive())
    })
}

pub(super) fn deactivate(state: &mut N9State) {
    let Some(handle) = seat_handle(state) else {
        return;
    };
    let (im, ctx) = {
        let mut inner = handle.inner.lock().unwrap();
        inner.pending_delete = None;
        inner.preedit_cursor = None;
        inner.preedit_text.clear();
        (inner.bound.clone(), inner.context.take())
    };
    if let (Some(im), Some(ctx)) = (im, ctx) {
        if im.is_alive() && ctx.is_alive() {
            im.deactivate(&ctx);
        }
    }
}

fn seat_handle(state: &N9State) -> Option<ImV1Handle> {
    state.seat.user_data().get::<ImV1Handle>().cloned()
}

fn open_context(state: &N9State, hint: Option<(u32, u32)>) {
    let Some(handle) = seat_handle(state) else {
        return;
    };
    let im = {
        let inner = handle.inner.lock().unwrap();
        inner.bound.clone()
    };
    let Some(im) = im.filter(|im| im.is_alive()) else {
        return;
    };
    let old = {
        let mut inner = handle.inner.lock().unwrap();
        inner.context.take()
    };
    if let Some(old) = old {
        if old.is_alive() {
            im.deactivate(&old);
        }
    }
    let Some(client) = im.client() else {
        return;
    };
    let ctx = match client.create_resource::<ZwpInputMethodContextV1, _, N9State>(
        &state.display_handle,
        im.version(),
        CtxData {
            handle: handle.clone(),
        },
    ) {
        Ok(ctx) => ctx,
        Err(err) => {
            tracing::warn!("zwp_input_method_v1 context: {err:?}");
            return;
        }
    };
    {
        let mut inner = handle.inner.lock().unwrap();
        inner.pending_delete = None;
        inner.preedit_cursor = None;
        inner.preedit_text.clear();
        inner.context = Some(ctx.clone());
    }
    im.activate(&ctx);
    if let Some((hint, purpose)) = hint {
        ctx.content_type(hint, purpose);
    }
    ctx.commit_state(0);
}

fn current(state: &N9State, ctx: &ZwpInputMethodContextV1) -> bool {
    seat_handle(state).is_some_and(|handle| {
        handle
            .inner
            .lock()
            .unwrap()
            .context
            .as_ref()
            .is_some_and(|current| current.is_alive() && current == ctx)
    })
}

fn take_delete(state: &N9State) -> (u32, u32) {
    let Some(handle) = seat_handle(state) else {
        return (0, 0);
    };
    let mut inner = handle.inner.lock().unwrap();
    inner.preedit_text.clear();
    inner.preedit_cursor = None;
    inner.pending_delete.take().unwrap_or((0, 0))
}

fn deliver_commit(state: &mut N9State, before: u32, after: u32, text: String) {
    let text_input = state.seat.text_input().clone();
    let mut sent = false;
    text_input.with_active_text_input(|input, _| {
        if before != 0 || after != 0 {
            input.delete_surrounding_text(before, after);
        }
        input.commit_string(Some(text.clone()));
        sent = true;
    });
    if sent {
        text_input.done(false);
    }
}

fn deliver_preedit(state: &mut N9State, text: String, cursor: Option<i32>) {
    let (begin, end) = preedit_cursors(cursor, &text);
    let wire = if text.is_empty() { None } else { Some(text) };
    let text_input = state.seat.text_input().clone();
    let mut sent = false;
    text_input.with_active_text_input(|input, _| {
        input.preedit_string(wire.clone(), begin, end);
        sent = true;
    });
    if sent {
        text_input.done(false);
    }
}

fn deliver_keysym(state: &mut N9State, sym: u32, wl_state: u32, time: u32) {
    let Some(pressed) = key_pressed(wl_state) else {
        return;
    };
    if pressed {
        if let Some(text) = keysym_text(sym) {
            let text_input = state.seat.text_input().clone();
            let mut sent = false;
            text_input.with_active_text_input(|input, _| {
                input.commit_string(Some(text.clone()));
                sent = true;
            });
            if sent {
                text_input.done(false);
                return;
            }
        }
    }
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    // Active layout, any shift level. Level is not applied: the key is injected as-is.
    let Some(keycode) = keyboard.keycode_for_keysym(Keysym::new(sym)) else {
        return;
    };
    inject_keycode(state, keycode, pressed, time);
}

fn inject_evdev(state: &mut N9State, evdev: u32, wl_state: u32, time: u32) {
    let Some(pressed) = key_pressed(wl_state) else {
        return;
    };
    inject_keycode(state, Keycode::new(evdev.saturating_add(8)), pressed, time);
}

fn inject_keycode(state: &mut N9State, keycode: Keycode, pressed: bool, time: u32) {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    let serial = SERIAL_COUNTER.next_serial();
    let when = InputTime::from_millis(time);
    let key_state = if pressed { KeyState::Pressed } else { KeyState::Released };
    if state.seat.input_method().keyboard_grabbed() {
        if keyboard
            .input_intercept::<(), _>(KeyboardSource::MAIN, state, keycode, key_state, |_, _, _| ())
            .is_some()
        {
            keyboard.input_forward_bypassing_grab(state, keycode, key_state, serial, when, true);
        }
    } else {
        keyboard.input::<(), _>(state, keycode, key_state, serial, when, |_, _, _| {
            FilterResult::Forward
        });
    }
}

fn key_pressed(state: u32) -> Option<bool> {
    match state {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn keysym_text(sym: u32) -> Option<String> {
    let ch = char::from_u32(keyboard::xkb::keysym_to_utf32(Keysym::new(sym)))?;
    if ch.is_control() {
        None
    } else {
        Some(ch.to_string())
    }
}

/// v1 index is a byte offset from the cursor. v3 only deletes bytes that
/// touch the cursor. A range with a gap is not sent.
fn delete_span(index: i32, length: u32) -> Option<(u32, u32)> {
    if length == 0 {
        return None;
    }
    let start = i64::from(index);
    let end = start + i64::from(length);
    if end < 0 || start > 0 {
        return None;
    }
    let before = if start < 0 { (-start) as u32 } else { 0 };
    let after = if end > 0 { end as u32 } else { 0 };
    Some((before, after))
}

fn preedit_cursors(index: Option<i32>, text: &str) -> (i32, i32) {
    match index {
        Some(index) if index < 0 => (-1, -1),
        Some(index) => {
            let at = floor_boundary(text, index);
            (at, at)
        }
        None => {
            let end = text.len() as i32;
            (end, end)
        }
    }
}

fn floor_boundary(text: &str, index: i32) -> i32 {
    let mut i = (index as usize).min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i as i32
}

impl GlobalDispatch2<ZwpInputMethodV1, N9State> for ImV1Global {
    fn bind(
        &self,
        state: &mut N9State,
        _dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwpInputMethodV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        let im = data_init.init(
            resource,
            MethodData {
                handle: self.handle.clone(),
            },
        );
        let reject = {
            let inner = self.handle.inner.lock().unwrap();
            inner.bound.as_ref().is_some_and(|bound| {
                bound.is_alive() && bound.client().as_ref() != Some(client)
            })
        };
        if reject {
            im.post_error(0u32, "only one zwp_input_method_v1 client");
            return;
        }
        {
            let mut inner = self.handle.inner.lock().unwrap();
            inner.bound = Some(im);
        }
        if state.input_hub.im_active {
            open_context(state, None);
        }
    }

    fn can_view(&self, client: &Client) -> bool {
        let mut inner = self.handle.inner.lock().unwrap();
        if inner.bound.as_ref().is_some_and(|bound| !bound.is_alive()) {
            inner.bound = None;
            inner.context = None;
        }
        match inner.bound.as_ref() {
            Some(bound) => bound.client().as_ref() == Some(client),
            None => true,
        }
    }
}

impl Dispatch2<ZwpInputMethodV1, N9State> for MethodData {
    fn request(
        &self,
        _state: &mut N9State,
        _client: &Client,
        _resource: &ZwpInputMethodV1,
        request: zwp_input_method_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        // No requests on this interface. The generated enum is non-exhaustive.
        let _ = request;
    }

    fn destroyed(&self, _state: &mut N9State, _client: ClientId, resource: &ZwpInputMethodV1) {
        let mut inner = self.handle.inner.lock().unwrap();
        if inner.bound.as_ref().is_some_and(|bound| bound == resource) {
            inner.bound = None;
            inner.context = None;
            inner.pending_delete = None;
            inner.preedit_cursor = None;
            inner.preedit_text.clear();
        }
    }
}

impl Dispatch2<ZwpInputMethodContextV1, N9State> for CtxData {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        resource: &ZwpInputMethodContextV1,
        request: zwp_input_method_context_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        if !current(state, resource) {
            if let zwp_input_method_context_v1::Request::GrabKeyboard { keyboard } = request {
                let _ = data_init.init(keyboard, KbData);
            }
            return;
        }
        match request {
            zwp_input_method_context_v1::Request::Destroy => {}
            zwp_input_method_context_v1::Request::CommitString { text, .. } => {
                let (before, after) = take_delete(state);
                deliver_commit(state, before, after, text);
            }
            zwp_input_method_context_v1::Request::PreeditString { text, .. } => {
                let cursor = {
                    let mut inner = self.handle.inner.lock().unwrap();
                    inner.preedit_text.clone_from(&text);
                    inner.preedit_cursor.take()
                };
                deliver_preedit(state, text, cursor);
            }
            zwp_input_method_context_v1::Request::PreeditStyling { .. } => {}
            zwp_input_method_context_v1::Request::PreeditCursor { index } => {
                let text = {
                    let mut inner = self.handle.inner.lock().unwrap();
                    inner.preedit_cursor = Some(index);
                    inner.preedit_text.clone()
                };
                if !text.is_empty() {
                    deliver_preedit(state, text, Some(index));
                }
            }
            zwp_input_method_context_v1::Request::DeleteSurroundingText { index, length } => {
                if let Some(span) = delete_span(index, length) {
                    let mut inner = self.handle.inner.lock().unwrap();
                    let slot = inner.pending_delete.get_or_insert((0, 0));
                    slot.0 = slot.0.saturating_add(span.0);
                    slot.1 = slot.1.saturating_add(span.1);
                }
            }
            zwp_input_method_context_v1::Request::CursorPosition { .. } => {}
            zwp_input_method_context_v1::Request::ModifiersMap { .. } => {}
            zwp_input_method_context_v1::Request::Keysym {
                sym, state: key_state, time, ..
            } => deliver_keysym(state, sym, key_state, time),
            zwp_input_method_context_v1::Request::GrabKeyboard { keyboard } => {
                let _ = data_init.init(keyboard, KbData);
            }
            zwp_input_method_context_v1::Request::Key {
                key, state: key_state, time, ..
            } => inject_evdev(state, key, key_state, time),
            zwp_input_method_context_v1::Request::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(keyboard) = state.seat.get_keyboard() {
                    keyboard.with_xkb_state(state, |mut ctx| {
                        ctx.set_modifier_mask(mods_depressed, mods_latched, mods_locked, group);
                    });
                }
            }
            zwp_input_method_context_v1::Request::Language { .. }
            | zwp_input_method_context_v1::Request::TextDirection { .. } => {}
            _ => {}
        }
    }

    fn destroyed(&self, _state: &mut N9State, _client: ClientId, resource: &ZwpInputMethodContextV1) {
        let mut inner = self.handle.inner.lock().unwrap();
        if inner.context.as_ref().is_some_and(|ctx| ctx == resource) {
            inner.context = None;
        }
    }
}

impl Dispatch2<WlKeyboard, N9State> for KbData {
    fn request(
        &self,
        _state: &mut N9State,
        _client: &Client,
        _resource: &WlKeyboard,
        request: wl_keyboard::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            wl_keyboard::Request::Release => {}
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{delete_span, preedit_cursors};

    #[test]
    fn delete_touching_cursor_maps_to_v3() {
        assert_eq!(delete_span(-2, 2), Some((2, 0)));
        assert_eq!(delete_span(0, 3), Some((0, 3)));
        assert_eq!(delete_span(-1, 4), Some((1, 3)));
    }

    #[test]
    fn delete_with_a_gap_is_not_sent() {
        assert_eq!(delete_span(-5, 2), None);
        assert_eq!(delete_span(2, 2), None);
        assert_eq!(delete_span(0, 0), None);
    }

    #[test]
    fn preedit_cursor_hides_or_lands_on_a_boundary() {
        assert_eq!(preedit_cursors(Some(-1), "я"), (-1, -1));
        assert_eq!(preedit_cursors(None, "я"), (2, 2));
        assert_eq!(preedit_cursors(Some(1), "я"), (0, 0));
    }
}
