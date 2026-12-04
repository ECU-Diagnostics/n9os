pub mod drm;
pub mod headless;
pub mod schedule;
pub mod winit;

use smithay::backend::renderer::{ImportDma, ImportMemWl};

use crate::{protocols, state::N9State};

pub enum BackendData {
    Uninit,
    Headless(headless::HeadlessData),
    Winit(winit::WinitData),
    Drm(drm::DrmData),
}

/// Render one frame when the panel is on.
///
/// `state.backend` is [`BackendData::Uninit`] for the duration of the backend
/// render call and restored before return. Do not read `state.backend` from
/// inside `DrmData::render`.
pub fn redraw(state: &mut N9State) {
    if !state.dpms_on {
        // Не рисуем. DRM один раз отпускает застрявший буфер, если Pace просит.
        if let BackendData::Drm(data) = &mut state.backend {
            data.release_while_off();
        }
        state.needs_redraw = false;
        crate::stats::dpms_skip();
        return;
    }

    let backend = std::mem::replace(&mut state.backend, BackendData::Uninit);
    // DRM: `Ok(true)` — flip ещё в полёте. Флаг оставляем, vblank сам нарисует,
    // если буфер уже ждёт. Пока pending, второй `queue_frame` не ставим.
    let mut deferred = false;
    let (backend, frame) = match backend {
        BackendData::Headless(mut data) => {
            let frame = data.render(state);
            (BackendData::Headless(data), frame)
        }
        BackendData::Winit(mut data) => {
            let frame = data.render(state);
            (BackendData::Winit(data), frame)
        }
        BackendData::Drm(mut data) => {
            deferred = match data.render(state) {
                Ok(pending) => pending,
                Err(err) => {
                    tracing::error!("drm render: {err}");
                    false
                }
            };
            // DRM keeps its own pixels. A `None` here must not clear `last_frame`
            // if `DrmData::render` stored one.
            (BackendData::Drm(data), None)
        }
        BackendData::Uninit => (BackendData::Uninit, None),
    };
    state.backend = backend;
    if let Some(frame) = frame {
        state.last_frame = Some(frame);
    }
    // Shell's 16 ms timer sets this again while an animation is running.
    state.needs_redraw = deferred;
    protocols::screencopy_finish(state);
}

pub fn apply_dpms(state: &mut N9State) {
    let on = state.dpms_on;
    // DrmData на время вызова снаружи `state`, чтобы послать один frame callback.
    let backend = std::mem::replace(&mut state.backend, BackendData::Uninit);
    let backend = match backend {
        BackendData::Drm(mut data) => {
            data.set_dpms(on, state);
            BackendData::Drm(data)
        }
        other => other,
    };
    state.backend = backend;
}

/// Validate a dmabuf. DRM has no import hook on `DrmData`, so those imports are accepted.
pub fn import_dmabuf(
    state: &mut N9State,
    dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
) -> bool {
    match &mut state.backend {
        BackendData::Headless(data) => data.import_dmabuf(dmabuf),
        BackendData::Winit(data) => data.import_dmabuf(dmabuf),
        BackendData::Drm(_) => true,
        BackendData::Uninit => false,
    }
}

pub(crate) fn advertise_buffer_formats<R>(state: &mut N9State, renderer: &mut R)
where
    R: ImportDma + ImportMemWl,
{
    state.shm_state.update_formats(renderer.shm_formats());
    let _global = state
        .dmabuf_state
        .create_global::<N9State>(&state.display_handle, renderer.dmabuf_formats());
}
