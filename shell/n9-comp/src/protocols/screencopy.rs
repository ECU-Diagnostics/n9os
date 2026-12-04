use std::sync::OnceLock;
use std::time::Duration;

use smithay::output::Output;
use smithay::reexports::wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, Flags, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::{
    backend::ClientId, Client, DataInit, DisplayHandle, New, Resource,
};
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};
use smithay::wayland::shm::with_buffer_contents_mut;
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::render::FramePixels;
use crate::state::N9State;

use super::{output_logical_size, output_physical_size, output_scale};

const MANAGER_VERSION: u32 = 3;

static AFTER_PRESENT: OnceLock<fn(&mut N9State)> = OnceLock::new();

/// `image_copy` finishes pending frames on the same present. Registered from its `create_global`.
pub(super) fn set_after_present(hook: fn(&mut N9State)) {
    let _ = AFTER_PRESENT.set(hook);
}

#[derive(Debug, Default)]
struct CopyGlobal;

#[derive(Debug, Default)]
struct FrameData;

#[derive(Debug)]
pub(super) struct Capture {
    frame: ZwlrScreencopyFrameV1,
    rect: Rectangle<i32, Physical>,
    buffer: Option<WlBuffer>,
    rendered: bool,
    finished: bool,
}

pub(super) fn create_global(dh: &DisplayHandle) {
    let _ = dh
        .create_global::<N9State, ZwlrScreencopyManagerV1, CopyGlobal>(MANAGER_VERSION, CopyGlobal);
}

/// A capture is waiting for pixels, so the next DRM frame must be read back.
///
/// DRM only readbacks when this is true, and a non-capture frame stores
/// `last_frame = None`. Image-copy waits on the same present, so a pending
/// frame has to count or the copy runs after the pixels were cleared.
pub fn screencopy_wants_frame(state: &N9State) -> bool {
    let waiting = state
        .protocols_extra
        .captures
        .iter()
        .any(|capture| !capture.finished && capture.frame.is_alive());
    waiting || super::image_copy::wants_frame()
}

pub fn screencopy_finish(state: &mut N9State) {
    state
        .protocols_extra
        .captures
        .retain(|capture| capture.frame.is_alive());
    let count = state.protocols_extra.captures.len();
    for idx in 0..count {
        if state.protocols_extra.captures[idx].finished {
            continue;
        }
        if state.protocols_extra.captures[idx].buffer.is_some() {
            complete_capture(state, idx);
        } else if state.last_frame.is_some() || !state.dpms_on {
            state.protocols_extra.captures[idx].rendered = true;
        }
    }
    if let Some(hook) = AFTER_PRESENT.get().copied() {
        hook(state);
    }
}

impl GlobalDispatch2<ZwlrScreencopyManagerV1, N9State> for CopyGlobal {
    fn bind(
        &self,
        _state: &mut N9State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        data_init.init(resource, CopyGlobal);
    }
}

impl Dispatch2<ZwlrScreencopyManagerV1, N9State> for CopyGlobal {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        _manager: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => {
                // No cursor plane on the phone. The flag must not fail the capture.
                let _ = overlay_cursor;
                let frame = data_init.init(frame, FrameData);
                if !state.output.owns(&output) || !state.dpms_on {
                    tracing::warn!(owns = state.output.owns(&output), dpms = state.dpms_on, "screencopy rejected");
                    fail_immediately(state, frame, Rectangle::default());
                    return;
                }
                let size = output_physical_size(&state.output);
                if size.w <= 0 || size.h <= 0 {
                    fail_immediately(state, frame, Rectangle::default());
                    return;
                }
                let rect = Rectangle::from_size(size);
                begin_capture(state, frame, rect);
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => {
                // No cursor plane on the phone. The flag must not fail the capture.
                let _ = overlay_cursor;
                let frame = data_init.init(frame, FrameData);
                if !state.output.owns(&output) || !state.dpms_on || width <= 0 || height <= 0 {
                    fail_immediately(state, frame, Rectangle::default());
                    return;
                }
                let Some(rect) = region_physical(&state.output, x, y, width, height) else {
                    fail_immediately(state, frame, Rectangle::default());
                    return;
                };
                begin_capture(state, frame, rect);
            }
            zwlr_screencopy_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch2<ZwlrScreencopyFrameV1, N9State> for FrameData {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        resource: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => {
                on_copy(state, resource, buffer);
            }
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                on_copy(state, resource, buffer);
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut N9State, _client: ClientId, resource: &ZwlrScreencopyFrameV1) {
        state
            .protocols_extra
            .captures
            .retain(|capture| capture.frame != *resource);
    }
}

fn begin_capture(
    state: &mut N9State,
    frame: ZwlrScreencopyFrameV1,
    rect: Rectangle<i32, Physical>,
) {
    let width = u32::try_from(rect.size.w).unwrap_or(0);
    let height = u32::try_from(rect.size.h).unwrap_or(0);
    let stride = width.saturating_mul(4);
    // Before v3 a client copies on the first `buffer` event, so a second offer means a second copy.
    frame.buffer(Format::Xrgb8888, width, height, stride);
    if frame.version() >= 3 {
        frame.buffer(Format::Argb8888, width, height, stride);
        frame.buffer_done();
    }
    state.protocols_extra.captures.push(Capture {
        frame,
        rect,
        buffer: None,
        rendered: false,
        finished: false,
    });
    state.needs_redraw = true;
}

fn fail_immediately(
    state: &mut N9State,
    frame: ZwlrScreencopyFrameV1,
    rect: Rectangle<i32, Physical>,
) {
    tracing::debug!("screencopy capture rejected");
    frame.failed();
    state.protocols_extra.captures.push(Capture {
        frame,
        rect,
        buffer: None,
        rendered: true,
        finished: true,
    });
}

fn on_copy(state: &mut N9State, frame: &ZwlrScreencopyFrameV1, buffer: WlBuffer) {
    let Some(idx) = state
        .protocols_extra
        .captures
        .iter()
        .position(|capture| &capture.frame == frame)
    else {
        frame.failed();
        return;
    };
    let (finished, has_buffer, rendered) = {
        let capture = &state.protocols_extra.captures[idx];
        (capture.finished, capture.buffer.is_some(), capture.rendered)
    };
    // Already failed (screen off, bad region): the client sent copy before reading `failed`.
    if finished && !has_buffer {
        return;
    }
    if has_buffer {
        frame.post_error(
            zwlr_screencopy_frame_v1::Error::AlreadyUsed,
            "screencopy frame already used",
        );
        return;
    }
    state.protocols_extra.captures[idx].buffer = Some(buffer);
    if rendered {
        complete_capture(state, idx);
    } else {
        state.needs_redraw = true;
    }
}

fn complete_capture(state: &mut N9State, idx: usize) {
    let (frame, rect, buffer) = {
        let capture = &state.protocols_extra.captures[idx];
        if capture.finished {
            return;
        }
        let Some(buffer) = capture.buffer.clone() else {
            return;
        };
        (capture.frame.clone(), capture.rect, buffer)
    };
    if !frame.is_alive() {
        state.protocols_extra.captures[idx].finished = true;
        return;
    }

    let copied = if !state.dpms_on {
        false
    } else if let Some(pixels) = state.last_frame.as_ref() {
        blit_rgba_to_drm(pixels, rect, &buffer)
    } else {
        false
    };
    if copied {
        // Row 0 of last_frame is the top of the panel (DRM и headless — сверху вниз),
        // поэтому YInvert не ставим.
        frame.flags(Flags::empty());
        if frame.version() >= 2 {
            let width = u32::try_from(rect.size.w).unwrap_or(0);
            let height = u32::try_from(rect.size.h).unwrap_or(0);
            frame.damage(0, 0, width, height);
        }
        let time: Duration = state.clock.now().into();
        let secs = time.as_secs();
        frame.ready((secs >> 32) as u32, secs as u32, time.subsec_nanos());
    } else {
        tracing::warn!(dpms = state.dpms_on, has_frame = state.last_frame.is_some(), "screencopy copy failed");
        frame.failed();
    }
    state.protocols_extra.captures[idx].finished = true;
}

/// Output-local logical region. A rect that is not fully on the output fails.
///
/// wlr-screencopy says to clip. A rect that sticks out is failed instead, so the
/// copy never samples past the framebuffer and the client is not offered a size
/// other than the one it asked for (scaled).
fn region_physical(
    output: &Output,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Option<Rectangle<i32, Physical>> {
    let logical = output_logical_size(output);
    if !region_contained(logical.w, logical.h, x, y, width, height) {
        return None;
    }
    let requested = Rectangle::new(
        Point::from((x, y)),
        Size::<i32, Logical>::from((width, height)),
    );
    let physical = requested.to_physical_precise_round(output_scale(output));
    let bounds = Rectangle::from_size(output_physical_size(output));
    let physical = bounds.intersection(physical)?;
    if physical.is_empty() || physical.size.w <= 0 || physical.size.h <= 0 {
        None
    } else {
        Some(physical)
    }
}

fn region_contained(out_w: i32, out_h: i32, x: i32, y: i32, width: i32, height: i32) -> bool {
    if out_w <= 0 || out_h <= 0 || width <= 0 || height <= 0 || x < 0 || y < 0 {
        return false;
    }
    match (x.checked_add(width), y.checked_add(height)) {
        (Some(right), Some(bottom)) => right <= out_w && bottom <= out_h,
        _ => false,
    }
}

pub(super) fn blit_rgba_to_drm(
    pixels: &FramePixels,
    rect: Rectangle<i32, Physical>,
    buffer: &WlBuffer,
) -> bool {
    if rect.loc.x < 0 || rect.loc.y < 0 || rect.size.w <= 0 || rect.size.h <= 0 {
        return false;
    }
    let src_w = pixels.width as usize;
    let src_h = pixels.height as usize;
    let x0 = rect.loc.x as usize;
    let y0 = rect.loc.y as usize;
    let width = rect.size.w as usize;
    let height = rect.size.h as usize;
    if x0
        .checked_add(width)
        .map(|right| right > src_w)
        .unwrap_or(true)
        || y0
            .checked_add(height)
            .map(|bottom| bottom > src_h)
            .unwrap_or(true)
    {
        return false;
    }
    let Some(src_bytes) = src_w.checked_mul(src_h).and_then(|px| px.checked_mul(4)) else {
        return false;
    };
    if pixels.rgba.len() < src_bytes {
        return false;
    }

    let write = with_buffer_contents_mut(buffer, |ptr, len, data| {
        if data.format != Format::Argb8888 && data.format != Format::Xrgb8888 {
            return false;
        }
        if data.width as usize != width || data.height as usize != height {
            return false;
        }
        if data.offset < 0 || data.stride < data.width.saturating_mul(4) {
            return false;
        }
        let offset = data.offset as usize;
        let stride = data.stride as usize;
        let Some(end) = stride
            .checked_mul(height)
            .and_then(|bytes| bytes.checked_add(offset))
        else {
            return false;
        };
        if end > len {
            return false;
        }
        let argb = data.format == Format::Argb8888;
        // The pool pointer is valid only for this callback. Bytes are stored, not borrowed.
        unsafe {
            let base = ptr.add(offset);
            for row in 0..height {
                let dst = base.add(row * stride);
                let src_y = y0 + row;
                for col in 0..width {
                    let src_x = x0 + col;
                    let si = (src_y * src_w + src_x) * 4;
                    let red = pixels.rgba[si];
                    let green = pixels.rgba[si + 1];
                    let blue = pixels.rgba[si + 2];
                    let alpha = pixels.rgba[si + 3];
                    let pixel = dst.add(col * 4);
                    std::ptr::write(pixel, blue);
                    std::ptr::write(pixel.add(1), green);
                    std::ptr::write(pixel.add(2), red);
                    std::ptr::write(pixel.add(3), if argb { alpha } else { 0xff });
                }
            }
        }
        true
    });
    matches!(write, Ok(true))
}

#[cfg(test)]
mod tests {
    use super::region_contained;

    #[test]
    fn region_outside_the_output_is_rejected() {
        assert!(region_contained(100, 50, 0, 0, 100, 50));
        assert!(region_contained(100, 50, 90, 40, 10, 10));
        assert!(!region_contained(100, 50, -1, 0, 10, 10));
        assert!(!region_contained(100, 50, 0, -1, 10, 10));
        assert!(!region_contained(100, 50, 90, 0, 11, 10));
        assert!(!region_contained(100, 50, 0, 40, 10, 11));
        assert!(!region_contained(100, 50, 100, 0, 1, 1));
        assert!(!region_contained(100, 50, 0, 0, 0, 10));
        assert!(!region_contained(100, 50, i32::MAX, 0, 1, 1));
    }
}
