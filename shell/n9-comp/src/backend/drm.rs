//! Один GPU, одна панель. Libseat, GBM, GLES, `DrmCompositor`.
//!
//! VBlank — кадр уже на экране. Сразу `frame_submitted` (отпуск буферов), затем
//! frame callback, и только если клиент уже закоммитил — композит и `queue_frame`
//! в том же обработчике. Пока flip в полёте, новый коммит не ставит второй кадр:
//! иначе очередь занята весь интервал и показ уезжает на vblank через один.
//! Пустой кадр не добавляет `Timer` в 16 мс поверх идущего vblank.

use std::time::{Duration, Instant};

use smithay::{
    backend::{
        allocator::{
            dmabuf::AsDmabuf,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Buffer as AllocBuffer, Format, Fourcc,
        },
        drm::{
            compositor::{
                DrmCompositor, FrameError, FrameFlags, PrimaryPlaneElement, PrimarySwapchainElement,
            },
            exporter::gbm::GbmFramebufferExporter,
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, Framebuffer, NodeType,
        },
        egl::{EGLContext, EGLDisplay},
        libinput::LibinputInputBackend,
        renderer::{
            gles::GlesRenderer,
            Bind, ExportMem, ImportDma, ImportMemWl, Renderer, Texture,
        },
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
        udev::{all_gpus, primary_gpu},
    },
    desktop::utils::send_frames_surface_tree,
    output::{Mode as OutputMode, OutputModeSource, Scale as OutputScale},
    reexports::calloop::timer::{TimeoutAction, Timer},
    reexports::{
        calloop::{LoopHandle, RegistrationToken},
        drm::control::{
            connector::{self, State as ConnectorState},
            crtc, Device as ControlDevice, ModeTypeFlags,
        },
        input::Libinput,
        rustix::fs::OFlags,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{DeviceFd, Transform},
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufGlobal},
};
use tracing::{info, warn};

use super::schedule::{self, Action, Pace};
use crate::state::N9State;

type GbmAlloc = GbmAllocator<DrmDeviceFd>;
type GbmExport = GbmFramebufferExporter<DrmDeviceFd>;
type Compositor = DrmCompositor<GbmAlloc, GbmExport, (), DrmDeviceFd>;
type PanelElement = crate::render::N9RenderElement<GlesRenderer>;

const CLEAR: smithay::backend::renderer::Color32F =
    smithay::backend::renderer::Color32F::new(17.0 / 255.0, 19.0 / 255.0, 24.0 / 255.0, 1.0);

/// 8-bit only. Adreno 612 scanout of 10-bit formats is unreliable.
const COLOR_FORMATS: &[Fourcc] = &[
    Fourcc::Argb8888,
    Fourcc::Abgr8888,
    Fourcc::Xrgb8888,
    Fourcc::Xbgr8888,
];

/// DRM_MODE_DPMS_ON / DRM_MODE_DPMS_OFF. drm-ffi is not a direct dependency.
const DPMS_ON: u64 = 0;
const DPMS_OFF: u64 = 3;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

pub struct DrmData {
    session: LibSeatSession,
    device: DrmDevice,
    compositor: Compositor,
    renderer: GlesRenderer,
    connector: connector::Handle,
    crtc: crtc::Handle,
    libinput: Libinput,
    /// Локальный затвор DPMS. `render` дополнительно смотрит `N9State::dpms_on`.
    powered: bool,
    /// Один кадр в полёте и период панели. Не путать с calloop-таймером.
    pace: Pace,
    /// Запасной таймер: потерянный irq или пустой кадр без грядущего vblank.
    /// `None` — таймера нет, vblank ведёт ритм сам.
    idle_timer: Option<RegistrationToken>,
    /// До этой метки vblank — хвост кадра, который мы уже закрыли сами.
    /// Иначе опоздавший irq снимет уже следующий flip.
    stale_vblank_until_us: Option<u64>,
    /// Dropping a token removes the calloop source.
    #[allow(dead_code)]
    session_token: RegistrationToken,
    #[allow(dead_code)]
    drm_token: RegistrationToken,
    #[allow(dead_code)]
    libinput_token: RegistrationToken,
    /// `DmabufGlobal` is Copy and does not remove the global on drop.
    /// Agent 1 must leave `DmabufState::new()` without a global.
    #[allow(dead_code)]
    dmabuf_global: DmabufGlobal,
}

pub fn init(state: &mut N9State) -> Result<DrmData, BoxError> {
    let (mut session, notifier) = LibSeatSession::new().map_err(box_err)?;
    let seat_name = session.seat();
    info!(seat = %seat_name, "libseat session open");

    let session_token = state
        .loop_handle
        .insert_source(notifier, on_session)
        .map_err(box_err)?;

    let path = gpu_path(&seat_name)?;
    info!(?path, "using gpu");
    let fd = session
        .open(
            &path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        )
        .map_err(box_err)?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let (mut device, drm_notifier) = DrmDevice::new(fd.clone(), true).map_err(box_err)?;
    let drm_token = state
        .loop_handle
        .insert_source(drm_notifier, on_drm)
        .map_err(box_err)?;

    let (connector_info, crtc, drm_mode) = pick_output(&device)?;
    let connector = connector_info.handle();
    let iface = format!(
        "{}-{}",
        connector_info.interface().as_str(),
        connector_info.interface_id()
    );
    let scale = panel_scale();
    let wl_mode = OutputMode::from(drm_mode);
    state.output.set_preferred(wl_mode);
    state.output.change_current_state(
        Some(wl_mode),
        Some(Transform::Normal),
        Some(OutputScale::Fractional(scale)),
        Some((0, 0).into()),
    );
    crate::output::note_scale(scale);
    info!(connector = %iface, ?wl_mode.size, scale, "panel mode");

    let gbm = GbmDevice::new(fd).map_err(box_err)?;
    // SAFETY: the display is created on this thread and is not current elsewhere.
    let egl_display = unsafe { EGLDisplay::new(gbm.clone()).map_err(box_err)? };
    let context = EGLContext::new(&egl_display).map_err(box_err)?;
    // SAFETY: the context was just created on this thread.
    let renderer = unsafe { GlesRenderer::new(context).map_err(box_err)? };

    let primary_node = DrmNode::from_path(&path).ok();
    let render_node = primary_node.and_then(|node| {
        node.node_with_type(NodeType::Render)
            .and_then(|node| node.ok())
    });
    let import_node = render_node.or(primary_node);
    let feedback_dev = render_node
        .map(|node| node.dev_id())
        .unwrap_or_else(|| device.device_id());

    let surface = device
        .create_surface(crtc, drm_mode, &[connector])
        .map_err(box_err)?;
    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    let exporter = GbmFramebufferExporter::new(gbm, import_node.into());
    let mut render_formats: Vec<Format> = renderer
        .egl_context()
        .dmabuf_render_formats()
        .iter()
        .copied()
        .collect();
    if render_formats.is_empty() {
        render_formats = renderer.dmabuf_formats().iter().copied().collect();
    }
    let compositor = DrmCompositor::new(
        OutputModeSource::from(&state.output),
        surface,
        None,
        allocator,
        exporter,
        COLOR_FORMATS.iter().copied(),
        render_formats.clone(),
        device.cursor_size(),
        None::<GbmDevice<DrmDeviceFd>>,
    )
    .map_err(box_err)?;

    state.shm_state.update_formats(renderer.shm_formats());
    let dmabuf_global = advertise_dmabuf(state, feedback_dev, &render_formats);

    let libinput_ctx = crate::input::open_libinput(&seat_name).map_err(box_err)?;
    let libinput = libinput_ctx.clone();
    let input_backend = LibinputInputBackend::new(libinput_ctx);
    let libinput_token = state
        .loop_handle
        .insert_source(input_backend, |event, _, data| {
            crate::input::process_input_event(data, event);
        })
        .map_err(box_err)?;

    Ok(DrmData {
        session,
        device,
        compositor,
        renderer,
        connector,
        crtc,
        libinput,
        powered: true,
        pace: Pace::new(schedule::period_us(wl_mode.refresh)),
        idle_timer: None,
        stale_vblank_until_us: None,
        session_token,
        drm_token,
        libinput_token,
        dmabuf_global,
    })
}

impl DrmData {
    /// `Ok(true)`: flip ещё в полёте, перерисовку надо повторить на vblank.
    ///
    /// Callback здесь не шлём: его отдаёт vblank, когда кадр уже на экране.
    /// `draw_frame` на DRM не вызывается, поэтому двойной посылки нет.
    pub fn render(&mut self, state: &mut N9State) -> Result<bool, BoxError> {
        if !self.powered || !state.dpms_on {
            // redraw сюда уже не пускает. Не вооружать таймер и не слать callback.
            return Ok(false);
        }
        if !self.session.is_active() || !self.device.is_active() {
            return Ok(false);
        }
        let now = mono_us(state);
        if self.pace.pending {
            let queued_for = self
                .pace
                .queued_at_us
                .map(|queued| now.saturating_sub(queued))
                .unwrap_or(0);
            // Дольше двух периодов irq нет — не держим панель до старых 100 мс.
            if queued_for < self.pace.lost_irq_delay_us() {
                crate::stats::deferred();
                return Ok(true);
            }
            warn!("vblank потерян, рисуем без него");
            if let Err(err) = self.compositor.frame_submitted() {
                warn!(%err, "frame_submitted после потерянного vblank");
            }
            self.pace.release_flip();
            self.note_forced_submit(now);
            self.disarm_timer(&state.loop_handle);
        }
        match self.pace.on_client_commit(now) {
            Action::Wait => {
                crate::stats::deferred();
                return Ok(true);
            }
            Action::CallbackOnly => {
                self.arm_callback_fallback(state, now);
                return Ok(false);
            }
            Action::PresentAndCallback => {}
        }
        // Снимок тормозит на заборе GPU и копирует всю панель — только для захвата.
        let capture = state.screenshot_due || crate::protocols::screencopy_wants_frame(state);

        if capture {
            if let Err(err) = self.compositor.reset_state() {
                warn!(%err, "reset_state for screenshot");
            }
            self.compositor.reset_buffer_ages();
        }

        let started = Instant::now();
        let scale = state.output.current_scale().fractional_scale();
        let elements = build_elements(&mut self.renderer, state, scale);
        // Снимок должен попасть в swapchain, иначе glReadPixels видит не весь кадр.
        let flags = if capture {
            FrameFlags::empty()
        } else {
            FrameFlags::DEFAULT
        };
        let result = self
            .compositor
            .render_frame(&mut self.renderer, &elements, CLEAR, flags)
            .map_err(box_err)?;
        if result.is_empty {
            crate::stats::empty();
            // На экране ничего не сменилось. Callback — по границе периода, не «+16 мс».
            self.arm_callback_fallback(state, mono_us(state));
            return Ok(false);
        }

        let pixels = if capture {
            read_primary(&mut self.renderer, &result)
        } else {
            None
        };
        drop(result);

        match self.compositor.queue_frame(()) {
            Ok(()) => {
                let queued_at = mono_us(state);
                if self.pace.queue_is_late(queued_at) {
                    crate::stats::late_queue();
                }
                self.pace.note_queued(queued_at);
                crate::stats::frame(started.elapsed());
                // Не callback: он уйдёт на vblank этого кадра. Таймер — только если irq пропадёт.
                self.arm_timer(state, self.pace.lost_irq_delay_us());
            }
            Err(FrameError::EmptyFrame) => {
                self.arm_callback_fallback(state, mono_us(state));
                return Ok(false);
            }
            Err(err) => return Err(box_err(err)),
        }
        // Без свежего чтения старые пиксели врут; screencopy их не получает.
        state.last_frame = pixels;
        Ok(false)
    }

    fn arm_callback_fallback(&mut self, state: &N9State, now_us: u64) {
        let Some(delay) = self.pace.fallback_delay_us(now_us) else {
            return;
        };
        self.arm_timer(state, delay);
    }

    /// Снимает предыдущий таймер. Из обработчика самого таймера не вызывать:
    /// calloop не даёт удалить источник, который сейчас стреляет.
    fn disarm_timer(&mut self, handle: &LoopHandle<'static, N9State>) {
        if let Some(token) = self.idle_timer.take() {
            handle.remove(token);
        }
    }

    /// Принудительный `frame_submitted` без события. Следующий irq раньше
    /// чем через период — это хвост старого кадра, его нельзя закрывать ещё раз.
    fn note_forced_submit(&mut self, now_us: u64) {
        let refresh = self.pace.refresh_us.max(1);
        let slack = 2_000.min(refresh);
        self.stale_vblank_until_us = Some(now_us.saturating_add(refresh.saturating_sub(slack)));
    }

    fn arm_timer(&mut self, state: &N9State, delay_us: u64) {
        self.disarm_timer(&state.loop_handle);
        let delay = Duration::from_micros(delay_us.max(1));
        match state
            .loop_handle
            .insert_source(Timer::from_duration(delay), |_, _, state| {
                on_pace_timer(state);
                TimeoutAction::Drop
            }) {
            Ok(token) => self.idle_timer = Some(token),
            Err(err) => warn!(%err, "таймер ритма кадра"),
        }
    }

    /// Пока DPMS выключен: один `frame_submitted`, если Pace ещё держит буфер.
    /// Ни callback, ни таймер.
    pub(super) fn release_while_off(&mut self) {
        let screen = self.pace.set_screen(false);
        if !screen.release {
            return;
        }
        if let Err(err) = self.compositor.frame_submitted() {
            warn!(%err, "frame_submitted пока экран выключен");
        }
        // Иначе следующий `set_screen` снова увидит `pending`.
        self.pace.release_flip();
    }

    /// DPMS коннектора и активное состояние CRTC.
    ///
    /// Atomic msm/freedreno часто оставляет свойство DPMS неизменяемым. `clear`
    /// ставит CRTC ACTIVE в false — это и гасит панель.
    /// `queue_frame` после `reset_state` включает её обратно.
    ///
    /// `state.backend` на время вызова — `Uninit`: метод читает выход и часы,
    /// но не бэкенд. Гамму и режим CRTC не трогает.
    pub fn set_dpms(&mut self, on: bool, state: &N9State) {
        // Повтор того же режима (powerd шлёт On ещё раз) не сбрасывает flip в полёте.
        if self.powered == on {
            return;
        }
        self.powered = on;
        self.disarm_timer(&state.loop_handle);
        let screen = self.pace.set_screen(on);
        if screen.release {
            if let Err(err) = self.compositor.frame_submitted() {
                warn!(%err, "frame_submitted на dpms");
            }
        }
        self.pace.release_flip();
        self.stale_vblank_until_us = None;
        set_connector_dpms(&self.device, self.connector, on);
        if on {
            if let Err(err) = self.compositor.reset_state() {
                warn!(%err, "reset_state on dpms on");
            }
            self.compositor.reset_buffer_ages();
            // Переход off→on: один callback тем, кто ждал. Не Present и не таймер 16 мс.
            if screen.callback {
                send_presented_frames(state);
            }
        } else if let Err(err) = self.compositor.clear() {
            warn!(%err, "clear on dpms off");
        } else {
            self.compositor.reset_buffers();
        }
    }
}

fn box_err(err: impl std::fmt::Display) -> BoxError {
    err.to_string().into()
}

fn panel_scale() -> f64 {
    match std::env::var("N9_SCALE") {
        Ok(raw) => raw
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(crate::output::PANEL_SCALE),
        Err(_) => crate::output::PANEL_SCALE,
    }
}

fn gpu_path(seat: &str) -> Result<std::path::PathBuf, BoxError> {
    if let Some(path) = primary_gpu(seat).map_err(box_err)? {
        return Ok(path);
    }
    all_gpus(seat)
        .map_err(box_err)?
        .into_iter()
        .next()
        .ok_or_else(|| box_err("no drm card for this seat"))
}

fn pick_output(
    device: &DrmDevice,
) -> Result<
    (
        connector::Info,
        crtc::Handle,
        smithay::reexports::drm::control::Mode,
    ),
    BoxError,
> {
    let resources = device.resource_handles().map_err(box_err)?;
    let mut best: Option<(
        u8,
        connector::Info,
        crtc::Handle,
        smithay::reexports::drm::control::Mode,
    )> = None;
    for handle in resources.connectors() {
        let info = match device
            .get_connector(*handle, true)
            .or_else(|_| device.get_connector(*handle, false))
        {
            Ok(info) => info,
            Err(err) => {
                warn!(?err, "get_connector");
                continue;
            }
        };
        if info.state() != ConnectorState::Connected || info.modes().is_empty() {
            continue;
        }
        if is_non_desktop(device, info.handle()) {
            info!(
                connector = %info.interface().as_str(),
                "skipping non-desktop connector"
            );
            continue;
        }
        let Some(crtc) = crtc_for(device, &info) else {
            warn!(connector = %info.interface().as_str(), "no crtc");
            continue;
        };
        let Some(mode) = preferred_mode(&info) else {
            continue;
        };
        let rank = connector_rank(info.interface().as_str());
        let take = best.as_ref().map(|(prev, ..)| rank < *prev).unwrap_or(true);
        if take {
            best = Some((rank, info, crtc, mode));
        }
    }
    best.map(|(_, info, crtc, mode)| (info, crtc, mode))
        .ok_or_else(|| box_err("no connected panel connector"))
}

fn connector_rank(interface: &str) -> u8 {
    let name = interface.to_ascii_lowercase();
    if name.contains("dsi") || name.contains("mipi") {
        0
    } else if name.contains("edp") || name.contains("lvds") || name.contains("dpi") {
        1
    } else {
        2
    }
}

fn preferred_mode(info: &connector::Info) -> Option<smithay::reexports::drm::control::Mode> {
    let modes = info.modes();
    modes
        .iter()
        .copied()
        .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or_else(|| modes.first().copied())
}

fn crtc_for(device: &DrmDevice, info: &connector::Info) -> Option<crtc::Handle> {
    if let Some(encoder) = info.current_encoder() {
        if let Ok(encoder) = device.get_encoder(encoder) {
            if let Some(crtc) = encoder.crtc() {
                return Some(crtc);
            }
        }
    }
    let resources = device.resource_handles().ok()?;
    info.encoders().iter().find_map(|handle| {
        let encoder = device.get_encoder(*handle).ok()?;
        resources
            .filter_crtcs(encoder.possible_crtcs())
            .into_iter()
            .next()
    })
}

fn is_non_desktop(device: &DrmDevice, handle: connector::Handle) -> bool {
    let Ok(props) = device.get_properties(handle) else {
        return false;
    };
    props
        .into_iter()
        .find_map(|(prop, value)| {
            let info = device.get_property(prop).ok()?;
            if info.name().to_str() != Ok("non-desktop") {
                return None;
            }
            info.value_type().convert_value(value).as_boolean()
        })
        .unwrap_or(false)
}

fn set_connector_dpms(device: &DrmDevice, connector: connector::Handle, on: bool) {
    let Ok(props) = device.get_properties(connector) else {
        warn!("connector properties unavailable");
        return;
    };
    let value = if on { DPMS_ON } else { DPMS_OFF };
    for (prop, _) in props {
        let Ok(info) = device.get_property(prop) else {
            continue;
        };
        if info.name().to_str() != Ok("DPMS") {
            continue;
        }
        if let Err(err) = device.set_property(connector, prop, value) {
            warn!(%err, on, "DPMS property set failed");
        }
        return;
    }
    warn!("connector has no DPMS property");
}

fn advertise_dmabuf(state: &mut N9State, device: libc::dev_t, formats: &[Format]) -> DmabufGlobal {
    let dh = state.display_handle.clone();
    match DmabufFeedbackBuilder::new(device, formats.iter().copied()).build() {
        Ok(feedback) => state
            .dmabuf_state
            .create_global_with_default_feedback::<N9State>(&dh, &feedback),
        Err(err) => {
            warn!(%err, "dmabuf feedback unavailable, advertising v3 formats");
            state
                .dmabuf_state
                .create_global::<N9State>(&dh, formats.iter().copied())
        }
    }
}

/// Front-to-back elements of the shell scene (same builder as headless/winit).
fn build_elements(renderer: &mut GlesRenderer, state: &N9State, _scale: f64) -> Vec<PanelElement> {
    crate::render::scene_elements(renderer, state, Instant::now()).0
}

fn read_primary<B, F>(
    renderer: &mut GlesRenderer,
    result: &smithay::backend::drm::compositor::RenderFrameResult<'_, B, F, PanelElement>,
) -> Option<crate::render::FramePixels>
where
    B: AllocBuffer + AsDmabuf,
    F: Framebuffer,
{
    let PrimaryPlaneElement::Swapchain(element) = &result.primary_element else {
        // Direct scan-out: the primary plane is a client buffer, not the composited image.
        return None;
    };
    read_swapchain(renderer, element)
}

fn read_swapchain<B, F>(
    renderer: &mut GlesRenderer,
    element: &PrimarySwapchainElement<B, F>,
) -> Option<crate::render::FramePixels>
where
    B: AllocBuffer + AsDmabuf,
    F: Framebuffer,
{
    for _ in 0..8 {
        if element.sync.wait().is_ok() {
            break;
        }
    }
    let _ = renderer.wait(&element.sync);

    let mut dmabuf = element.buffer().export().ok()?;
    let target = renderer.bind(&mut dmabuf).ok()?;
    let size = AllocBuffer::size(element.buffer());
    let mapping = ExportMem::copy_framebuffer(
        renderer,
        &target,
        smithay::utils::Rectangle::from_size(size),
        Fourcc::Abgr8888,
    )
    .ok()?;
    let bytes = renderer.map_texture(&mapping).ok()?;
    let width = mapping.width();
    let height = mapping.height();
    let stride = width as usize * 4;
    if width == 0 || height == 0 || bytes.len() < stride * height as usize {
        return None;
    }
    // Чтение dmabuf панели уже сверху вниз, хотя `GlesMapping::flipped()` = true
    // (как и в offscreen, см. render.rs). Переворот давал перевёрнутый снимок grim (25.10).
    let rgba = bytes[..stride * height as usize].to_vec();
    Some(crate::render::FramePixels { width, height, rgba })
}

/// Один callback на показ. Headless и winit сюда не ходят: им хватает `draw_frame`.
fn send_presented_frames(state: &N9State) {
    let time = state.clock.now();
    let output = &state.output;
    let mut sent: Vec<WlSurface> = Vec::new();
    let mut once = |surface: &WlSurface| {
        if sent.iter().any(|known| known == surface) || crate::quiet::surface_quiet(surface) {
            return;
        }
        sent.push(surface.clone());
        send_frames_surface_tree(surface, output, time, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    };
    for (surface, _) in crate::input::im_popup_surfaces(state) {
        once(&surface);
    }
    for item in crate::shell::draw_items(state, Instant::now()) {
        once(&item.surface);
    }
}

fn drm_data(state: &mut N9State) -> Option<&mut DrmData> {
    match &mut state.backend {
        crate::backend::BackendData::Drm(data) => Some(data),
        _ => None,
    }
}

fn mono_us(state: &N9State) -> u64 {
    // `Clock::now` — метка smithay, не `Duration`. Тот же перевод, что в screencopy.
    let elapsed: Duration = state.clock.now().into();
    u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX)
}

fn on_drm(
    event: DrmEvent,
    _: &mut Option<smithay::backend::drm::DrmEventMetadata>,
    state: &mut N9State,
) {
    match event {
        DrmEvent::VBlank(crtc) => on_vblank(state, crtc),
        DrmEvent::Error(err) => warn!(%err, "drm device error"),
    }
}

fn on_vblank(state: &mut N9State, crtc: crtc::Handle) {
    let ready = state.needs_redraw;
    let now = mono_us(state);
    let (action, timer) = {
        let Some(drm) = drm_data(state) else {
            return;
        };
        if crtc != drm.crtc {
            return;
        }
        if let Some(until) = drm.stale_vblank_until_us.take() {
            if now < until {
                // Хвост кадра, который уже закрыли по таймауту.
                return;
            }
        }
        // Сначала отпуск буферов предыдущего кадра. Не откладывать на потом.
        if let Err(err) = drm.compositor.frame_submitted() {
            warn!(%err, "frame_submitted");
        }
        crate::stats::vblank();
        let action = drm.pace.on_vblank(now, ready);
        (action, drm.idle_timer.take())
    };
    if let Some(token) = timer {
        state.loop_handle.remove(token);
    }
    // Callback до композита, затем flush: клиент начинает следующий кадр
    // параллельно с рендером, а не после опоздавшего idle.
    send_presented_frames(state);
    let _ = state.display_handle.flush_clients();
    if matches!(action, Action::PresentAndCallback) {
        // Буфер уже ждал. Flip ставим в этом же обработчике, не на следующем vblank.
        // Если буфера не было, `queue_frame` здесь не вызываем: pending снова занял бы интервал.
        state.needs_redraw = true;
        super::redraw(state);
    }
}

fn on_pace_timer(state: &mut N9State) {
    // Источник сейчас стреляет: токен только забываем, `remove` нельзя.
    let dpms_on = state.dpms_on;
    let pending = {
        let Some(drm) = drm_data(state) else {
            return;
        };
        drm.idle_timer = None;
        if !drm.powered || !dpms_on {
            return;
        }
        drm.pace.pending
    };
    if pending {
        warn!("vblank потерян, отпускаем застрявший кадр");
        let now = mono_us(state);
        if let Some(drm) = drm_data(state) {
            if let Err(err) = drm.compositor.frame_submitted() {
                warn!(%err, "frame_submitted после потерянного vblank");
            }
            drm.pace.release_flip();
            drm.note_forced_submit(now);
        }
        send_presented_frames(state);
        let _ = state.display_handle.flush_clients();
        state.needs_redraw = true;
        super::redraw(state);
        return;
    }
    // Пустой такт без irq. Не считаем это vblank в статистике.
    send_presented_frames(state);
    let _ = state.display_handle.flush_clients();
}

fn on_session(event: SessionEvent, _: &mut (), state: &mut N9State) {
    match event {
        SessionEvent::PauseSession => {
            let timer = {
                let Some(drm) = drm_data(state) else {
                    return;
                };
                let _ = drm.libinput.suspend();
                drm.pace.release_flip();
                drm.stale_vblank_until_us = None;
                drm.device.pause();
                drm.idle_timer.take()
            };
            if let Some(token) = timer {
                state.loop_handle.remove(token);
            }
            info!("session paused");
        }
        SessionEvent::ActivateSession => {
            {
                let Some(drm) = drm_data(state) else {
                    return;
                };
                if let Err(err) = drm.libinput.resume() {
                    warn!(?err, "libinput resume");
                }
                if let Err(err) = drm.device.activate(false) {
                    warn!(%err, "drm activate");
                }
                if drm.powered {
                    if let Err(err) = drm.compositor.reset_state() {
                        warn!(%err, "reset_state on activate");
                    }
                    drm.compositor.reset_buffer_ages();
                }
            }
            state.needs_redraw = true;
            info!("session active");
        }
    }
}
