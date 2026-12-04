//! ext-image-copy-capture-v1 and ext-output-image-capture-source-v1.
//!
//! Types come from smithay's wayland-protocols reexport (staging). No vendored XML.
//! Session state lives here, not on `ProtocolExtra`: `protocols/mod.rs` only adds the
//! module and `create_global`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::{
    ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
    ext_output_image_capture_source_manager_v1::{self, ExtOutputImageCaptureSourceManagerV1},
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::Transform as WlTransform;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};
use smithay::wayland::image_capture_source::ImageCaptureSource;
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::shm::with_buffer_contents;
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::render::FramePixels;
use crate::state::N9State;

use super::output_physical_size;
use super::screencopy::blit_rgba_to_drm;

const VERSION: u32 = 1;
/// `ext_output_image_capture_source_manager_v1` has no error enum. Foreign output uses this code.
const FOREIGN_OUTPUT: u32 = 1;

#[derive(Debug, Default)]
struct SourceMgr;

#[derive(Debug, Default)]
struct CopyMgr;

#[derive(Debug, Default)]
struct SourceSlot;

#[derive(Debug, Default)]
struct SessionSlot;

#[derive(Debug, Default)]
struct CursorSlot;

#[derive(Debug, Default)]
struct FrameSlot;

struct SourceRec {
    ours: bool,
}

struct SessionRec {
    obj: ExtImageCopyCaptureSessionV1,
    #[allow(dead_code)] // хранится для отладки/учёта источника сессии
    source: Option<ObjectId>,
    #[allow(dead_code)]
    ours: bool,
    width: i32,
    height: i32,
    stopped: bool,
    frame: Option<ObjectId>,
    /// Window of a toplevel capture source. `None` for output sessions.
    toplevel: Option<WlSurface>,
}

struct CursorRec {
    session: Option<ObjectId>,
}

struct FrameRec {
    obj: ExtImageCopyCaptureFrameV1,
    session_obj: ExtImageCopyCaptureSessionV1,
    session_id: ObjectId,
    buffer: Option<WlBuffer>,
    width: i32,
    height: i32,
    captured: bool,
    pending: bool,
    finished: bool,
    /// Pixels grabbed at `capture` time, used by `copy_into` instead of grabbing again.
    pre: Option<FramePixels>,
}

struct Book {
    sources: HashMap<ObjectId, SourceRec>,
    sessions: HashMap<ObjectId, SessionRec>,
    cursors: HashMap<ObjectId, CursorRec>,
    frames: HashMap<ObjectId, FrameRec>,
}

fn book() -> std::sync::MutexGuard<'static, Book> {
    static BOOK: OnceLock<Mutex<Book>> = OnceLock::new();
    BOOK.get_or_init(|| {
        Mutex::new(Book {
            sources: HashMap::new(),
            sessions: HashMap::new(),
            cursors: HashMap::new(),
            frames: HashMap::new(),
        })
    })
    .lock()
    .unwrap_or_else(|err| err.into_inner())
}

pub fn create_global(dh: &DisplayHandle) {
    super::screencopy::set_after_present(on_presented);
    let _ = dh.create_global::<N9State, ExtOutputImageCaptureSourceManagerV1, SourceMgr>(
        VERSION,
        SourceMgr,
    );
    let _ = dh.create_global::<N9State, ExtImageCopyCaptureManagerV1, CopyMgr>(VERSION, CopyMgr);
}

/// DRM readback is gated on [`super::screencopy::screencopy_wants_frame`].
pub(super) fn wants_frame() -> bool {
    book().frames.values().any(|frame| {
        frame.pending && !frame.finished && frame.obj.is_alive()
    })
}

pub fn on_presented(state: &mut N9State) {
    let pending: Vec<ObjectId> = {
        let book = book();
        book.frames
            .iter()
            .filter(|(_, frame)| frame.pending && !frame.finished)
            .map(|(id, _)| id.clone())
            .collect()
    };
    for id in pending {
        finish_frame(state, &id);
    }
}

impl GlobalDispatch2<ExtOutputImageCaptureSourceManagerV1, N9State> for SourceMgr {
    fn bind(
        &self,
        _state: &mut N9State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtOutputImageCaptureSourceManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        data_init.init(resource, SourceMgr);
    }
}

impl Dispatch2<ExtOutputImageCaptureSourceManagerV1, N9State> for SourceMgr {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        manager: &ExtOutputImageCaptureSourceManagerV1,
        request: ext_output_image_capture_source_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            ext_output_image_capture_source_manager_v1::Request::CreateSource { source, output } => {
                let ours = state.output.owns(&output);
                let obj = data_init.init(source, SourceSlot);
                book().sources.insert(obj.id(), SourceRec { ours });
                if !ours {
                    manager.post_error(FOREIGN_OUTPUT, "output is not owned by this compositor");
                }
            }
            ext_output_image_capture_source_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch2<ExtImageCaptureSourceV1, N9State> for SourceSlot {
    fn request(
        &self,
        _state: &mut N9State,
        _client: &Client,
        _resource: &ExtImageCaptureSourceV1,
        request: ext_image_capture_source_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            ext_image_capture_source_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(&self, _state: &mut N9State, _client: ClientId, resource: &ExtImageCaptureSourceV1) {
        // Протокол разрешает уничтожить источник сразу после create_session (grim так и делает):
        // открытые сессии живут дальше, забываем только сам источник.
        book().sources.remove(&resource.id());
    }
}

impl GlobalDispatch2<ExtImageCopyCaptureManagerV1, N9State> for CopyMgr {
    fn bind(
        &self,
        _state: &mut N9State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtImageCopyCaptureManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        data_init.init(resource, CopyMgr);
    }
}

impl Dispatch2<ExtImageCopyCaptureManagerV1, N9State> for CopyMgr {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        manager: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            ext_image_copy_capture_manager_v1::Request::CreateSession {
                session,
                source,
                options,
            } => {
                // No cursor plane. paint_cursors is accepted and composites nothing.
                let paint_ok = match options.into_result() {
                    Ok(_bits) => true,
                    Err(_) => false,
                };
                let obj = data_init.init(session, SessionSlot);
                if !paint_ok {
                    insert_stopped_session(obj.clone(), Some(source.id()), false, 0, 0);
                    obj.stopped();
                    manager.post_error(
                        ext_image_copy_capture_manager_v1::Error::InvalidOption,
                        "invalid option flag",
                    );
                    return;
                }
                open_session(state, obj, &source);
            }
            ext_image_copy_capture_manager_v1::Request::CreatePointerCursorSession {
                session,
                source: _,
                pointer: _,
            } => {
                // The phone does not draw a cursor. The cursor session produces no image.
                let obj = data_init.init(session, CursorSlot);
                let id = obj.id();
                book().cursors.insert(id, CursorRec { session: None });
            }
            ext_image_copy_capture_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

fn open_session(state: &N9State, obj: ExtImageCopyCaptureSessionV1, source: &ExtImageCaptureSourceV1) {
    let source_id = source.id();
    if let Some(src) = ImageCaptureSource::from_resource(source) {
        open_toplevel_session(state, obj, source_id, &src);
        return;
    }
    let size = output_physical_size(&state.output);
    let ours = book().sources.get(&source_id).is_some_and(|rec| rec.ours);
    if !ours || size.w <= 0 || size.h <= 0 {
        insert_stopped_session(obj.clone(), Some(source_id), ours, 0, 0);
        obj.stopped();
        if !ours {
            tracing::debug!("image-copy session rejected: source is not our output");
        }
        return;
    }
    let id = obj.id();
    book().sessions.insert(
        id,
        SessionRec {
            obj: obj.clone(),
            source: Some(source_id),
            ours: true,
            width: size.w,
            height: size.h,
            stopped: false,
            frame: None,
            toplevel: None,
        },
    );
    let width = u32::try_from(size.w).unwrap_or(0);
    let height = u32::try_from(size.h).unwrap_or(0);
    // Same shm formats screencopy offers. Dmabuf is not advertised: import into a
    // client dmabuf is not available, and a dmabuf buffer fails the frame.
    obj.buffer_size(width, height);
    obj.shm_format(Format::Xrgb8888);
    obj.shm_format(Format::Argb8888);
    obj.done();
}

fn open_toplevel_session(
    state: &N9State,
    obj: ExtImageCopyCaptureSessionV1,
    source_id: ObjectId,
    src: &ImageCaptureSource,
) {
    let surface = super::ext_toplevel::surface_of_source(state, src).flatten();
    let size = surface.as_ref().and_then(|surface| toplevel_size(state, surface));
    let (Some(surface), Some((width, height))) = (surface, size) else {
        // Window already closed or never mapped: nothing to capture.
        insert_stopped_session(obj.clone(), Some(source_id), true, 0, 0);
        obj.stopped();
        return;
    };
    book().sessions.insert(
        obj.id(),
        SessionRec {
            obj: obj.clone(),
            source: Some(source_id),
            ours: true,
            width,
            height,
            stopped: false,
            frame: None,
            toplevel: Some(surface),
        },
    );
    send_constraints(&obj, width, height);
}

fn send_constraints(obj: &ExtImageCopyCaptureSessionV1, width: i32, height: i32) {
    obj.buffer_size(u32::try_from(width).unwrap_or(0), u32::try_from(height).unwrap_or(0));
    obj.shm_format(Format::Xrgb8888);
    obj.shm_format(Format::Argb8888);
    obj.done();
}

/// Window geometry in output pixels. `None` while the window is gone or has no size yet.
fn toplevel_size(state: &N9State, surface: &WlSurface) -> Option<(i32, i32)> {
    let info = crate::shell::window_shot_info(state, surface)?;
    let scale = super::output_scale(&state.output);
    let size = info.geometry.size.to_f64().to_physical(scale).to_i32_round::<i32>();
    // 393 dp * 2.75 = 1080.75: a window that fills the panel is the panel, not one pixel wider.
    let panel = super::output_physical_size(&state.output);
    let (w, h) = (size.w.min(panel.w), size.h.min(panel.h));
    (w > 0 && h > 0).then_some((w, h))
}

fn insert_stopped_session(
    obj: ExtImageCopyCaptureSessionV1,
    source: Option<ObjectId>,
    ours: bool,
    width: i32,
    height: i32,
) {
    let id = obj.id();
    book().sessions.insert(
        id,
        SessionRec {
            obj,
            source,
            ours,
            width,
            height,
            stopped: true,
            frame: None,
            toplevel: None,
        },
    );
}

impl Dispatch2<ExtImageCopyCaptureSessionV1, N9State> for SessionSlot {
    fn request(
        &self,
        _state: &mut N9State,
        _client: &Client,
        resource: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            ext_image_copy_capture_session_v1::Request::CreateFrame { frame } => {
                create_frame(resource, frame, data_init);
            }
            ext_image_copy_capture_session_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(
        &self,
        _state: &mut N9State,
        _client: ClientId,
        resource: &ExtImageCopyCaptureSessionV1,
    ) {
        book().sessions.remove(&resource.id());
    }
}

fn create_frame(
    session: &ExtImageCopyCaptureSessionV1,
    frame: New<ExtImageCopyCaptureFrameV1>,
    data_init: &mut DataInit<'_, N9State>,
) {
    let (present, existing, width, height) = {
        let book = book();
        match book.sessions.get(&session.id()) {
            None => (false, None, 0, 0),
            Some(rec) => (true, rec.frame.clone(), rec.width, rec.height),
        }
    };
    let alive = existing
        .as_ref()
        .is_some_and(|id| book().frames.get(id).is_some_and(|frame| frame.obj.is_alive()));
    let obj = data_init.init(frame, FrameSlot);
    let id = obj.id();
    if !present || alive {
        book().frames.insert(
            id,
            dead_frame(obj, session.clone(), session.id(), width, height),
        );
        if alive {
            session.post_error(
                ext_image_copy_capture_session_v1::Error::DuplicateFrame,
                "create_frame sent before the previous frame was destroyed",
            );
        }
        return;
    }
    let mut book = book();
    if let Some(rec) = book.sessions.get_mut(&session.id()) {
        rec.frame = Some(id.clone());
    }
    book.frames.insert(
        id,
        FrameRec {
            obj,
            session_obj: session.clone(),
            session_id: session.id(),
            buffer: None,
            width,
            height,
            captured: false,
            pending: false,
            finished: false,
            pre: None,
        },
    );
}

fn dead_frame(
    obj: ExtImageCopyCaptureFrameV1,
    session_obj: ExtImageCopyCaptureSessionV1,
    session_id: ObjectId,
    width: i32,
    height: i32,
) -> FrameRec {
    FrameRec {
        obj,
        session_obj,
        session_id,
        buffer: None,
        width,
        height,
        captured: true,
        pending: false,
        finished: true,
        pre: None,
    }
}

impl Dispatch2<ExtImageCopyCaptureCursorSessionV1, N9State> for CursorSlot {
    fn request(
        &self,
        _state: &mut N9State,
        _client: &Client,
        resource: &ExtImageCopyCaptureCursorSessionV1,
        request: ext_image_copy_capture_cursor_session_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            ext_image_copy_capture_cursor_session_v1::Request::GetCaptureSession { session } => {
                let duplicate = book()
                    .cursors
                    .get(&resource.id())
                    .is_some_and(|cursor| cursor.session.is_some());
                let obj = data_init.init(session, SessionSlot);
                insert_cursor_capture(&mut book(), resource.id(), obj.clone());
                obj.stopped();
                if duplicate {
                    resource.post_error(
                        ext_image_copy_capture_cursor_session_v1::Error::DuplicateSession,
                        "get_capture_session sent twice",
                    );
                }
            }
            ext_image_copy_capture_cursor_session_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(
        &self,
        _state: &mut N9State,
        _client: ClientId,
        resource: &ExtImageCopyCaptureCursorSessionV1,
    ) {
        book().cursors.remove(&resource.id());
    }
}

fn insert_cursor_capture(
    book: &mut Book,
    cursor_id: ObjectId,
    obj: ExtImageCopyCaptureSessionV1,
) {
    let id = obj.id();
    if let Some(cursor) = book.cursors.get_mut(&cursor_id) {
        cursor.session = Some(id.clone());
    }
    book.sessions.insert(
        id,
        SessionRec {
            obj,
            source: None,
            ours: false,
            width: 0,
            height: 0,
            stopped: true,
            frame: None,
            toplevel: None,
        },
    );
}

impl Dispatch2<ExtImageCopyCaptureFrameV1, N9State> for FrameSlot {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        resource: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            ext_image_copy_capture_frame_v1::Request::Destroy => {}
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                let captured = book()
                    .frames
                    .get(&resource.id())
                    .is_some_and(|frame| frame.captured);
                if captured {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured,
                        "attach_buffer sent after capture",
                    );
                    return;
                }
                if let Some(frame) = book().frames.get_mut(&resource.id()) {
                    frame.buffer = Some(buffer);
                }
            }
            ext_image_copy_capture_frame_v1::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => {
                let captured = book()
                    .frames
                    .get(&resource.id())
                    .is_some_and(|frame| frame.captured);
                if captured {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured,
                        "damage_buffer sent after capture",
                    );
                    return;
                }
                if x < 0 || y < 0 || width <= 0 || height <= 0 {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::InvalidBufferDamage,
                        "invalid buffer damage",
                    );
                }
            }
            ext_image_copy_capture_frame_v1::Request::Capture => {
                on_capture(state, resource);
            }
            _ => {}
        }
    }

    fn destroyed(
        &self,
        _state: &mut N9State,
        _client: ClientId,
        resource: &ExtImageCopyCaptureFrameV1,
    ) {
        let mut book = book();
        let Some(frame) = book.frames.remove(&resource.id()) else {
            return;
        };
        if let Some(session) = book.sessions.get_mut(&frame.session_id) {
            if session.frame.as_ref() == Some(&resource.id()) {
                session.frame = None;
            }
        }
    }
}

fn on_capture(state: &mut N9State, resource: &ExtImageCopyCaptureFrameV1) {
    let id = resource.id();
    let (finished, captured, has_buffer, session_id) = {
        let book = book();
        let Some(frame) = book.frames.get(&id) else {
            return;
        };
        (
            frame.finished,
            frame.captured,
            frame.buffer.is_some(),
            frame.session_id.clone(),
        )
    };
    let stopped = book()
        .sessions
        .get(&session_id)
        .is_some_and(|session| session.stopped);
    if finished {
        return;
    }
    if captured {
        resource.post_error(
            ext_image_copy_capture_frame_v1::Error::AlreadyCaptured,
            "capture request has been sent",
        );
        return;
    }
    if !has_buffer {
        resource.post_error(
            ext_image_copy_capture_frame_v1::Error::NoBuffer,
            "capture sent without attach_buffer",
        );
        return;
    }
    let toplevel = book()
        .sessions
        .get(&session_id)
        .and_then(|session| session.toplevel.clone());
    if let Some(surface) = toplevel {
        capture_toplevel(state, resource, &session_id, &surface, stopped);
        return;
    }
    let gate = output_gate(stopped, state.dpms_on, state.last_frame.is_some());
    {
        let mut book = book();
        let Some(frame) = book.frames.get_mut(&id) else {
            return;
        };
        frame.captured = true;
        if gate == OutputGate::Wait {
            frame.pending = true;
        }
    }
    match gate {
        OutputGate::Stopped => fail_frame(&id, FailureReason::Stopped),
        OutputGate::ScreenOff => {
            // Panel off: nothing is composited, so there is no image to hand out.
            // Retryable (Unknown), session stays alive. grim does not retry and
            // prints "failed to copy output", so say why in the log.
            tracing::warn!("image-copy: output capture refused, screen is off (dpms)");
            fail_frame(&id, FailureReason::Unknown);
        }
        OutputGate::Ready => finish_frame(state, &id),
        OutputGate::Wait => state.needs_redraw = true,
    }
}

/// What `capture` on an output session does right now.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum OutputGate {
    Stopped,
    ScreenOff,
    Ready,
    Wait,
}

fn output_gate(stopped: bool, dpms_on: bool, has_frame: bool) -> OutputGate {
    if stopped {
        OutputGate::Stopped
    } else if !dpms_on {
        OutputGate::ScreenOff
    } else if has_frame {
        OutputGate::Ready
    } else {
        OutputGate::Wait
    }
}

/// `capture` on a window session: grab now when possible, otherwise wait for the next output frame.
fn capture_toplevel(
    state: &mut N9State,
    resource: &ExtImageCopyCaptureFrameV1,
    session_id: &ObjectId,
    surface: &WlSurface,
    stopped: bool,
) {
    let id = resource.id();
    let (frame_w, frame_h) = {
        let mut book = book();
        let Some(frame) = book.frames.get_mut(&id) else {
            return;
        };
        frame.captured = true;
        (frame.width, frame.height)
    };
    if stopped || !surface.is_alive() {
        fail_frame(&id, FailureReason::Stopped);
        return;
    }
    let Some((width, height)) = toplevel_size(state, surface) else {
        // Unmapped: the toplevel is gone for this client.
        fail_frame(&id, FailureReason::Stopped);
        return;
    };
    if (width, height) != (frame_w, frame_h) {
        // The window was resized: announce new constraints, the client retries with a new buffer.
        let session_obj = {
            let mut book = book();
            book.sessions.get_mut(session_id).map(|session| {
                session.width = width;
                session.height = height;
                session.obj.clone()
            })
        };
        if let Some(obj) = session_obj {
            if obj.is_alive() {
                send_constraints(&obj, width, height);
            }
        }
        fail_frame(&id, FailureReason::BufferConstraints);
        return;
    }
    match grab_toplevel(state, surface, width, height) {
        Grab::Pixels(pixels) => {
            if let Some(frame) = book().frames.get_mut(&id) {
                frame.pre = Some(pixels);
            }
            finish_frame(state, &id);
        }
        Grab::NeedFrame => {
            if let Some(frame) = book().frames.get_mut(&id) {
                frame.pending = true;
            }
            state.needs_redraw = true;
        }
        Grab::Fail(reason) => fail_frame(&id, reason),
    }
}

fn fail_frame(id: &ObjectId, reason: FailureReason) {
    let (frame_obj, session_obj, session_id) = {
        let mut book = book();
        let Some(frame) = book.frames.get_mut(id) else {
            return;
        };
        if frame.finished || !frame.obj.is_alive() {
            frame.finished = true;
            frame.pending = false;
            return;
        }
        frame.finished = true;
        frame.pending = false;
        (frame.obj.clone(), frame.session_obj.clone(), frame.session_id.clone())
    };
    if frame_obj.is_alive() {
        frame_obj.failed(reason);
    }
    if reason == FailureReason::Stopped && session_obj.is_alive() {
        let send = {
            let mut book = book();
            let already = book
                .sessions
                .get(&session_id)
                .is_some_and(|session| session.stopped);
            if let Some(session) = book.sessions.get_mut(&session_id) {
                session.stopped = true;
            }
            !already
        };
        if send {
            session_obj.stopped();
        }
    }
}

fn finish_frame(state: &mut N9State, id: &ObjectId) {
    let job = {
        let mut book = book();
        let Some(frame) = book.frames.get_mut(id) else {
            return;
        };
        if frame.finished || !frame.captured {
            return;
        }
        frame.pending = false;
        frame.finished = true;
        let buffer = frame.buffer.clone();
        let pre = frame.pre.take();
        let frame_obj = frame.obj.clone();
        let session_obj = frame.session_obj.clone();
        let session_id = frame.session_id.clone();
        let width = frame.width;
        let height = frame.height;
        let alive = frame_obj.is_alive();
        drop(book);
        let Some(buffer) = buffer else {
            if alive {
                frame_obj.failed(FailureReason::BufferConstraints);
            }
            return;
        };
        if !alive {
            return;
        }
        FrameJob {
            frame: frame_obj,
            session_obj,
            session_id,
            buffer,
            width,
            height,
            pre,
        }
    };
    match copy_into(state, &job) {
        Ok(()) => send_ready(state, &job),
        Err(reason) => {
            if job.frame.is_alive() {
                job.frame.failed(reason);
            }
            if reason == FailureReason::Stopped && job.session_obj.is_alive() {
                let send = {
                    let mut book = book();
                    let already = book
                        .sessions
                        .get(&job.session_id)
                        .is_some_and(|session| session.stopped);
                    if let Some(session) = book.sessions.get_mut(&job.session_id) {
                        session.stopped = true;
                    }
                    !already
                };
                if send {
                    job.session_obj.stopped();
                }
            }
        }
    }
}

struct FrameJob {
    frame: ExtImageCopyCaptureFrameV1,
    session_obj: ExtImageCopyCaptureSessionV1,
    session_id: ObjectId,
    buffer: WlBuffer,
    width: i32,
    height: i32,
    pre: Option<FramePixels>,
}

fn copy_into(state: &N9State, job: &FrameJob) -> Result<(), FailureReason> {
    let toplevel = book()
        .sessions
        .get(&job.session_id)
        .and_then(|session| session.toplevel.clone());
    // A window is readable with the screen off; an output frame is not.
    if toplevel.is_none() && !state.dpms_on {
        return Err(FailureReason::Unknown);
    }
    if get_dmabuf(&job.buffer).is_ok() {
        // No path writes the composited image into a client dmabuf. Fail, do not panic.
        return Err(FailureReason::BufferConstraints);
    }
    if !shm_matches(&job.buffer, job.width, job.height) {
        return Err(FailureReason::BufferConstraints);
    }
    if let Some(surface) = toplevel {
        let grabbed;
        let pixels: &FramePixels = match &job.pre {
            Some(pixels) => pixels,
            None => match grab_toplevel(state, &surface, job.width, job.height) {
                Grab::Pixels(pixels) => {
                    grabbed = pixels;
                    &grabbed
                }
                Grab::NeedFrame => return Err(FailureReason::Unknown),
                Grab::Fail(reason) => return Err(reason),
            },
        };
        let rect = Rectangle::from_size(Size::<i32, Physical>::from((job.width, job.height)));
        return if blit_rgba_to_drm(pixels, rect, &job.buffer) {
            Ok(())
        } else {
            Err(FailureReason::Unknown)
        };
    }
    let Some(pixels) = state.last_frame.as_ref() else {
        return Err(FailureReason::Unknown);
    };
    let rect = Rectangle::from_size(Size::<i32, Physical>::from((job.width, job.height)));
    if blit_rgba_to_drm(pixels, rect, &job.buffer) {
        Ok(())
    } else {
        Err(FailureReason::Unknown)
    }
}

fn shm_matches(buffer: &WlBuffer, width: i32, height: i32) -> bool {
    if width <= 0 || height <= 0 {
        return false;
    }
    let Ok(true) = with_buffer_contents(buffer, |_ptr, len, data| {
        if data.format != Format::Argb8888 && data.format != Format::Xrgb8888 {
            return false;
        }
        if data.width != width || data.height != height {
            return false;
        }
        if data.offset < 0 || data.stride < data.width.saturating_mul(4) {
            return false;
        }
        let offset = data.offset as usize;
        let stride = data.stride as usize;
        let height = height as usize;
        let Some(end) = stride
            .checked_mul(height)
            .and_then(|bytes| bytes.checked_add(offset))
        else {
            return false;
        };
        end <= len
    }) else {
        return false;
    };
    true
}

fn send_ready(state: &N9State, job: &FrameJob) {
    if !job.frame.is_alive() {
        return;
    }
    // last_frame is top-down (row 0 is the top of the panel), and the blit writes
    // that row into buffer row 0. Wayland's top-left is that origin, so the
    // transform applied to the buffer is Normal. Flipped180 is a vertical mirror
    // and would make a client that honors the event flip an upright image.
    // This protocol has no y-invert flag. wlr-screencopy's YInvert stays on that
    // protocol only; it is not copied here.
    job.frame.transform(WlTransform::Normal);
    let width = job.width;
    let height = job.height;
    job.frame.damage(0, 0, width, height);
    let time: Duration = state.clock.now().into();
    let secs = time.as_secs();
    job.frame
        .presentation_time((secs >> 32) as u32, secs as u32, time.subsec_nanos());
    job.frame.ready();
}

enum Grab {
    Pixels(FramePixels),
    /// Needs the next output frame (DRM reads back only on demand).
    NeedFrame,
    Fail(FailureReason),
}

/// Pixels of one window, `width` x `height` (its geometry in output pixels).
///
/// 1. The window's own shm buffer: works while minimized or hidden. Popups and
///    subsurfaces are not part of it.
/// 2. The output frame cropped to the window, only while the window is on screen.
///    A dmabuf window needs this path; it is not available once the window is
///    covered (recents) or minimized: then `Unknown`, the client keeps its last shot.
fn grab_toplevel(state: &N9State, surface: &WlSurface, width: i32, height: i32) -> Grab {
    let Some(info) = crate::shell::window_shot_info(state, surface) else {
        return Grab::Fail(FailureReason::Stopped);
    };
    if let Some(pixels) = shm_window_pixels(surface, info.geometry, width, height) {
        return Grab::Pixels(pixels);
    }
    if !info.visible {
        return Grab::Fail(FailureReason::Unknown);
    }
    if !state.dpms_on {
        return Grab::Fail(FailureReason::Unknown);
    }
    let scale = super::output_scale(&state.output);
    let origin = crate::shell::draw_items(state, std::time::Instant::now())
        .into_iter()
        .find(|item| item.surface == *surface && item.alpha >= 0.99 && item.is_identity())
        .map(|item| item.location);
    let Some(origin) = origin else {
        return Grab::Fail(FailureReason::Unknown);
    };
    let Some(frame) = state.last_frame.as_ref() else {
        return Grab::NeedFrame;
    };
    let top_left: Point<i32, Physical> = (origin + info.geometry.loc).to_physical_precise_round(scale);
    Grab::Pixels(crop_rgba(frame, top_left.x, top_left.y, width, height))
}

/// Copy `w` x `h` pixels at (x, y). Parts outside the frame stay transparent black.
fn crop_rgba(frame: &FramePixels, x: i32, y: i32, w: i32, h: i32) -> FramePixels {
    let (w, h) = (w.max(0) as usize, h.max(0) as usize);
    let mut rgba = vec![0u8; w * h * 4];
    let (fw, fh) = (frame.width as i64, frame.height as i64);
    for row in 0..h {
        let sy = y as i64 + row as i64;
        if sy < 0 || sy >= fh {
            continue;
        }
        let x0 = (-(x as i64)).max(0);
        let x1 = (fw - x as i64).min(w as i64);
        if x1 <= x0 {
            continue;
        }
        let src = ((sy * fw + x as i64 + x0) * 4) as usize;
        let dst = (row * w + x0 as usize) * 4;
        let len = ((x1 - x0) * 4) as usize;
        rgba[dst..dst + len].copy_from_slice(&frame.rgba[src..src + len]);
    }
    FramePixels {
        width: w as u32,
        height: h as u32,
        rgba,
    }
}

/// Nearest-neighbour copy of the window geometry out of the surface's shm buffer.
fn shm_window_pixels(
    surface: &WlSurface,
    geometry: Rectangle<i32, Logical>,
    width: i32,
    height: i32,
) -> Option<FramePixels> {
    let (buffer, surface_size, transform_normal) = with_renderer_surface_state(surface, |state| {
        (
            state.buffer().map(|buffer| (**buffer).clone()),
            state.surface_size(),
            state.buffer_transform() == smithay::utils::Transform::Normal,
        )
    })?;
    let buffer = buffer?;
    let surface_size = surface_size?;
    if !transform_normal || surface_size.w <= 0 || surface_size.h <= 0 || width <= 0 || height <= 0 {
        return None;
    }
    with_buffer_contents(&buffer, |ptr, len, data| {
        if data.format != Format::Argb8888 && data.format != Format::Xrgb8888 {
            return None;
        }
        if data.width <= 0 || data.height <= 0 || data.offset < 0 || data.stride < data.width.saturating_mul(4) {
            return None;
        }
        let (offset, stride) = (data.offset as usize, data.stride as usize);
        let end = stride.checked_mul(data.height as usize)?.checked_add(offset)?;
        if end > len {
            return None;
        }
        let opaque = data.format == Format::Xrgb8888;
        // Buffer pixels per logical unit (the client's buffer scale, or the viewport ratio).
        let rx = f64::from(data.width) / f64::from(surface_size.w);
        let ry = f64::from(data.height) / f64::from(surface_size.h);
        let src_x = f64::from(geometry.loc.x) * rx;
        let src_y = f64::from(geometry.loc.y) * ry;
        let src_w = f64::from(geometry.size.w) * rx;
        let src_h = f64::from(geometry.size.h) * ry;
        let (w, h) = (width as usize, height as usize);
        let mut rgba = vec![0u8; w * h * 4];
        // The pool pointer is valid only inside this callback.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        for row in 0..h {
            let sy = ((src_y + (row as f64 + 0.5) * src_h / h as f64) as i64).clamp(0, i64::from(data.height) - 1) as usize;
            let line = offset + sy * stride;
            for col in 0..w {
                let sx = ((src_x + (col as f64 + 0.5) * src_w / w as f64) as i64).clamp(0, i64::from(data.width) - 1) as usize;
                let p = line + sx * 4;
                let dst = (row * w + col) * 4;
                // Little-endian ARGB8888 is B, G, R, A in memory.
                rgba[dst] = bytes[p + 2];
                rgba[dst + 1] = bytes[p + 1];
                rgba[dst + 2] = bytes[p];
                rgba[dst + 3] = if opaque { 255 } else { bytes[p + 3] };
            }
        }
        Some(FramePixels {
            width: width as u32,
            height: height as u32,
            rgba,
        })
    })
    .ok()
    .flatten()
}

#[cfg(test)]
mod toplevel_tests {
    use super::*;

    #[test]
    fn output_gate_order() {
        assert_eq!(output_gate(true, false, false), OutputGate::Stopped);
        assert_eq!(output_gate(false, false, true), OutputGate::ScreenOff);
        assert_eq!(output_gate(false, true, true), OutputGate::Ready);
        assert_eq!(output_gate(false, true, false), OutputGate::Wait);
    }

    fn frame(w: u32, h: u32) -> FramePixels {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        FramePixels { width: w, height: h, rgba }
    }

    #[test]
    fn crop_inside_copies_the_window_rows() {
        let out = crop_rgba(&frame(10, 10), 2, 3, 4, 2);
        assert_eq!((out.width, out.height), (4, 2));
        assert_eq!(&out.rgba[0..4], &[2, 3, 7, 255]);
        assert_eq!(&out.rgba[(4 + 3) * 4..(4 + 3) * 4 + 4], &[5, 4, 7, 255]);
    }

    #[test]
    fn crop_outside_stays_transparent() {
        let out = crop_rgba(&frame(10, 10), -2, 8, 4, 4);
        assert_eq!(&out.rgba[0..4], &[0, 0, 0, 0]);
        // Row 0 is y = 8: x = 0 lands on column 2.
        assert_eq!(&out.rgba[2 * 4..2 * 4 + 4], &[0, 8, 7, 255]);
        // Rows past the frame are empty.
        assert!(out.rgba[2 * 4 * 4..].iter().all(|b| *b == 0));
    }
}
