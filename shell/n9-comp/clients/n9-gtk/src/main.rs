//! GTK-shaped stand-in for n9-comp.
//!
//! Default mode maps a layer-shell overlay with `keyboard-interactivity=none`
//! and an xdg toplevel. `argv[1]` is the report file; it always contains the
//! line `layer-ki=none` once those surfaces have been committed.
//!
//! shm pixels are native-endian `u32` words `0xAARRGGBB`.

use std::env;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{Event as FractionalScaleEvent, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shell::xdg::{XdgShell, XdgSurface};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::raw::RawPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    delegate_xdg_shell, delegate_xdg_window,
};
use wayland_client::backend::WaylandError;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// 2.75 = 330/120 when wp_fractional_scale_v1 is present.
const FRACTIONAL_SCALE_120: u32 = 330;
const INTEGER_SCALE_120: u32 = 360;
const RUN_FOR: Duration = Duration::from_secs(30);

const COLOR_LAYER: u32 = 0x663D_AEE9;
const COLOR_APP: u32 = 0xFFFC_FCFC;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-gtk: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let report = report_path()?;
    install_signals();

    let conn = Connection::connect_to_env().map_err(|err| format!("connect: {err}"))?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)
        .map_err(|err| format!("registry: {err}"))?;
    let qh = queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|err| format!("missing global wl_compositor: {err}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|err| format!("missing global wl_shm: {err}"))?;
    let xdg = XdgShell::bind(&globals, &qh)
        .map_err(|err| format!("missing global xdg_wm_base: {err}"))?;
    let viewporter: WpViewporter = globals
        .bind(&qh, 1..=1, ())
        .map_err(|err| format!("missing global wp_viewporter: {err}"))?;
    let fractional: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|err| format!("missing global zwlr_layer_shell_v1: {err}"))?;

    let mut app = App {
        compositor,
        shm,
        xdg,
        viewporter,
        fractional,
        layer_shell,
        output_state: OutputState::new(&globals, &qh),
        registry_state: RegistryState::new(&globals),
        output: None,
        slots: Vec::new(),
        report,
        exit: false,
        error: None,
    };

    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("roundtrip: {err}"))?;
    if app.output.is_none() {
        app.output = app.output_state.outputs().next();
    }
    if app.output.is_none() {
        return Err("no wl_output".into());
    }
    app.spawn(&qh)?;
    app.write_report()?;

    let pump = pump(&mut queue, &mut app);
    pump?;
    if let Some(err) = app.error {
        return Err(err);
    }
    Ok(())
}

fn report_path() -> Result<String, String> {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        usage();
        return Err("report path is argv[1]".into());
    };
    if args.next().is_some() {
        usage();
        return Err("unexpected extra arguments".into());
    }
    if path == "-h" || path == "--help" {
        usage();
        std::process::exit(0);
    }
    Ok(path)
}

fn usage() {
    eprintln!(
        "\
usage: n9-gtk <report-file>

  layer-shell overlay, keyboard-interactivity=none, plus an xdg toplevel.
  The report contains the line layer-ki=none.
"
    );
}

fn install_signals() {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_stop as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = 0;
        libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut());
    }
}

fn pump(queue: &mut EventQueue<App>, app: &mut App) -> Result<(), String> {
    let deadline = Instant::now() + RUN_FOR;
    loop {
        if STOP.load(Ordering::SeqCst) || Instant::now() >= deadline || app.exit {
            return Ok(());
        }
        if let Err(err) = queue.dispatch_pending(app) {
            return dispatch_result(app, err);
        }
        if app.exit || STOP.load(Ordering::SeqCst) || Instant::now() >= deadline {
            return Ok(());
        }
        if let Err(err) = flush_queue(queue, deadline) {
            return io_result(app, err);
        }
        if app.exit || STOP.load(Ordering::SeqCst) || Instant::now() >= deadline {
            return Ok(());
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let ready = poll_fd(guard.connection_fd().as_raw_fd(), libc::POLLIN, deadline)
            .map_err(|err| format!("poll: {err}"))?;
        if !ready {
            drop(guard);
            continue;
        }
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
            Err(WaylandError::Io(err)) => return io_result(app, err),
            Err(err) => return Err(format!("wayland read: {err}")),
        }
    }
}

fn flush_queue(queue: &EventQueue<App>, deadline: Instant) -> io::Result<()> {
    loop {
        match queue.flush() {
            Ok(()) => return Ok(()),
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {
                if !poll_fd(queue.as_fd().as_raw_fd(), libc::POLLOUT, deadline)? {
                    return Ok(());
                }
            }
            Err(WaylandError::Io(err)) => return Err(err),
            Err(err) => return Err(io::Error::new(ErrorKind::Other, err.to_string())),
        }
    }
}

fn poll_fd(fd: i32, events: libc::c_short, deadline: Instant) -> io::Result<bool> {
    loop {
        if STOP.load(Ordering::SeqCst) || Instant::now() >= deadline {
            return Ok(false);
        }
        let timeout_ms = i32::try_from(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis(),
        )
        .unwrap_or(i32::MAX);
        let mut pollfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(rc > 0);
    }
}

fn io_result(app: &App, err: io::Error) -> Result<(), String> {
    if is_disconnect(&err) && app.frame_ready() {
        Ok(())
    } else if is_disconnect(&err) {
        Err("wayland connection closed before the first frame".into())
    } else {
        Err(format!("wayland io: {err}"))
    }
}

fn dispatch_result(app: &App, err: wayland_client::DispatchError) -> Result<(), String> {
    let text = err.to_string();
    let disconnected = text.contains("Broken pipe")
        || text.contains("Connection reset")
        || text.contains("Connection aborted")
        || text.contains("unexpected EOF")
        || text.contains("connection closed");
    if disconnected && app.frame_ready() {
        Ok(())
    } else if disconnected {
        Err("wayland connection closed before the first frame".into())
    } else {
        Err(format!("dispatch: {text}"))
    }
}

fn is_disconnect(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::BrokenPipe
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof
    )
}

struct Slot {
    role: Role,
    viewport: WpViewport,
    frac: Option<WpFractionalScaleV1>,
    color: u32,
    logical: Option<(u32, u32)>,
    scale_120: u32,
    presented: Option<(u32, u32, u32)>,
    current: Option<(RawPool, wl_buffer::WlBuffer)>,
    retired: Vec<(RawPool, wl_buffer::WlBuffer)>,
}

enum Role {
    Layer(LayerSurface),
    Window(Window),
}

impl Role {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Role::Layer(layer) => layer.wl_surface(),
            Role::Window(window) => window.wl_surface(),
        }
    }
}

struct App {
    compositor: CompositorState,
    shm: Shm,
    xdg: XdgShell,
    viewporter: WpViewporter,
    fractional: Option<WpFractionalScaleManagerV1>,
    layer_shell: LayerShell,
    output_state: OutputState,
    registry_state: RegistryState,
    output: Option<wl_output::WlOutput>,
    slots: Vec<Slot>,
    report: String,
    exit: bool,
    error: Option<String>,
}

impl App {
    fn base_scale(&self) -> u32 {
        if self.fractional.is_some() {
            FRACTIONAL_SCALE_120
        } else {
            INTEGER_SCALE_120
        }
    }

    fn frame_ready(&self) -> bool {
        !self.slots.is_empty() && self.slots.iter().all(|slot| slot.presented.is_some())
    }

    fn write_report(&self) -> Result<(), String> {
        let text = "\
layer-ki=none
layer=overlay
keyboard-interactivity=none
toplevel=xdg
app-id=n9-gtk
";
        std::fs::write(&self.report, text).map_err(|err| format!("report: {err}"))
    }

    fn logical_output(&self) -> (u32, u32) {
        let Some(output) = self.output.as_ref() else {
            return (393, 851);
        };
        let Some(info) = self.output_state.info(output) else {
            return (393, 851);
        };
        if let Some((w, h)) = info.logical_size {
            if w > 0 && h > 0 {
                return (w as u32, h as u32);
            }
        }
        if let Some(mode) = info.modes.iter().find(|mode| mode.current).or(info.modes.first()) {
            let (pw, ph) = mode.dimensions;
            if pw > 0 && ph > 0 {
                let div = if self.fractional.is_some() {
                    2.75_f64
                } else {
                    f64::from(info.scale_factor.max(1))
                };
                let w = (f64::from(pw) / div).round().max(1.0) as u32;
                let h = (f64::from(ph) / div).round().max(1.0) as u32;
                return (w, h);
            }
        }
        (393, 851)
    }

    fn spawn(&mut self, qh: &QueueHandle<Self>) -> Result<(), String> {
        let Some(output) = self.output.clone() else {
            return Err("no wl_output".into());
        };
        let surface = self.prepare_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, ());
        let frac = self.fractional_for(&surface, qh);
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("n9-gtk"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(0);
        layer.set_size(0, 0);
        // Same call as n9-miniclient. None never takes keyboard focus from a window.
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.push_slot(Role::Layer(layer), viewport, frac, COLOR_LAYER);

        let surface = self.prepare_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, ());
        let frac = self.fractional_for(&surface, qh);
        let window = self.xdg.create_window(surface, WindowDecorations::None, qh);
        window.set_app_id("n9-gtk");
        window.set_title("n9-gtk");
        window.commit();
        self.push_slot(Role::Window(window), viewport, frac, COLOR_APP);
        Ok(())
    }

    fn prepare_surface(&self, qh: &QueueHandle<Self>) -> wl_surface::WlSurface {
        let surface = self.compositor.create_surface(qh);
        if self.fractional.is_none() && surface.version() >= 3 {
            surface.set_buffer_scale(3);
        }
        surface
    }

    fn fractional_for(
        &self,
        surface: &wl_surface::WlSurface,
        qh: &QueueHandle<Self>,
    ) -> Option<WpFractionalScaleV1> {
        self.fractional
            .as_ref()
            .map(|manager| manager.get_fractional_scale(surface, qh, ()))
    }

    fn push_slot(
        &mut self,
        role: Role,
        viewport: WpViewport,
        frac: Option<WpFractionalScaleV1>,
        color: u32,
    ) {
        self.slots.push(Slot {
            role,
            viewport,
            frac,
            color,
            logical: None,
            scale_120: self.base_scale(),
            presented: None,
            current: None,
            retired: Vec::new(),
        });
    }

    fn slot_of_surface(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.role.wl_surface() == surface)
    }

    fn on_configure(&mut self, idx: usize, hinted: (u32, u32), qh: &QueueHandle<Self>) {
        let (ow, oh) = self.logical_output();
        let size = (
            if hinted.0 == 0 { ow } else { hinted.0 }.max(1),
            if hinted.1 == 0 { oh } else { hinted.1 }.max(1),
        );
        self.slots[idx].logical = Some(size);
        self.paint_slot(idx, qh);
    }

    fn preferred_scale(&mut self, proxy: &WpFractionalScaleV1, scale: u32, qh: &QueueHandle<Self>) {
        if scale == 0 {
            return;
        }
        let Some(idx) = self
            .slots
            .iter()
            .position(|slot| slot.frac.as_ref() == Some(proxy))
        else {
            return;
        };
        if self.slots[idx].scale_120 == scale {
            return;
        }
        self.slots[idx].scale_120 = scale;
        if self.slots[idx].logical.is_some() {
            self.paint_slot(idx, qh);
        }
    }

    fn paint_slot(&mut self, idx: usize, qh: &QueueHandle<Self>) {
        if let Err(err) = self.try_paint(idx, qh) {
            self.fail(err);
        }
    }

    fn try_paint(&mut self, idx: usize, qh: &QueueHandle<Self>) -> Result<(), String> {
        let Some(logical) = self.slots[idx].logical else {
            return Ok(());
        };
        let scale_120 = self.slots[idx].scale_120;
        let key = (logical.0, logical.1, scale_120);
        let bw = scale_px(logical.0, scale_120);
        let bh = scale_px(logical.1, scale_120);
        if bw <= 0 || bh <= 0 || bw > 16_384 || bh > 16_384 {
            return Err(format!("buffer {bw}x{bh} is out of range"));
        }
        let cached = if self.slots[idx].presented == Some(key) {
            self.slots[idx].current.as_ref().map(|(_, buf)| buf.clone())
        } else {
            None
        };
        let buffer = match cached {
            Some(buf) => buf,
            None => self.make_buffer(idx, bw, bh, qh)?,
        };
        let fractional = self.fractional.is_some();
        let slot = &mut self.slots[idx];
        slot.viewport
            .set_destination(logical.0 as i32, logical.1 as i32);
        if let Role::Window(window) = &slot.role {
            window.set_window_geometry(0, 0, logical.0, logical.1);
        }
        let surface = slot.role.wl_surface().clone();
        if !fractional {
            if surface.version() < 3 {
                return Err(
                    "wl_surface < 3 cannot set buffer scale and fractional scale is missing".into(),
                );
            }
            surface.set_buffer_scale(3);
        }
        if surface.version() >= 4 {
            surface.damage_buffer(0, 0, bw, bh);
        } else {
            surface.damage(0, 0, logical.0 as i32, logical.1 as i32);
        }
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        slot.presented = Some(key);
        Ok(())
    }

    fn make_buffer(
        &mut self,
        idx: usize,
        bw: i32,
        bh: i32,
        qh: &QueueHandle<Self>,
    ) -> Result<wl_buffer::WlBuffer, String> {
        let color = self.slots[idx].color;
        let stride = bw * 4;
        let len = (stride as usize)
            .checked_mul(bh as usize)
            .ok_or("buffer allocation overflow")?;
        let mut pool = RawPool::new(len, &self.shm).map_err(|err| format!("shm pool: {err}"))?;
        {
            let mem = pool.mmap();
            fill_argb(&mut mem[..len], color);
        }
        let buffer = pool.create_buffer(0, bw, bh, stride, wl_shm::Format::Argb8888, (), qh);
        let slot = &mut self.slots[idx];
        if let Some(old) = slot.current.replace((pool, buffer.clone())) {
            slot.retired.push(old);
        }
        Ok(buffer)
    }

    fn fail(&mut self, err: impl Into<String>) {
        if self.error.is_none() {
            self.error = Some(err.into());
        }
        self.exit = true;
    }
}

fn scale_px(logical: u32, scale_120: u32) -> i32 {
    let px = (u64::from(logical) * u64::from(scale_120) + 60) / 120;
    i32::try_from(px).unwrap_or(i32::MAX)
}

fn fill_argb(buf: &mut [u8], color: u32) {
    let px = color.to_ne_bytes();
    for chunk in buf.chunks_exact_mut(4) {
        chunk.copy_from_slice(&px);
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.output.is_none() {
            self.output = Some(output);
        }
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.slot_of_surface(layer.wl_surface()).is_some() && !self.frame_ready() {
            self.fail("layer surface closed before the first frame");
        } else {
            self.exit = true;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(idx) = self.slot_of_surface(layer.wl_surface()) else {
            return;
        };
        self.on_configure(idx, configure.new_size, qh);
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        if self.slot_of_surface(window.wl_surface()).is_some() && !self.frame_ready() {
            self.fail("window closed before the first frame");
        } else {
            self.exit = true;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let Some(idx) = self.slot_of_surface(window.wl_surface()) else {
            return;
        };
        let hinted = (
            configure.new_size.0.map(|v| v.get()).unwrap_or(0),
            configure.new_size.1.map(|v| v.get()).unwrap_or(0),
        );
        self.on_configure(idx, hinted, qh);
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState];
}

impl Dispatch<WpFractionalScaleV1, ()> for App {
    fn event(
        state: &mut Self,
        proxy: &WpFractionalScaleV1,
        event: <WpFractionalScaleV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            FractionalScaleEvent::PreferredScale { scale } => {
                state.preferred_scale(proxy, scale, qh);
            }
            _ => {}
        }
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_registry!(App);
delegate_layer!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);

wayland_client::delegate_noop!(App: ignore WpViewporter);
wayland_client::delegate_noop!(App: ignore WpViewport);
wayland_client::delegate_noop!(App: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
