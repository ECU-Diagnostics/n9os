//! One opaque xdg toplevel for n9-comp animation screenshots.
//!
//! The buffer is solid #ff00aa (native-endian ARGB8888 `0xFFFF00AA`) covering
//! the configure. A frame callback is requested with that commit. The process
//! stays mapped until the compositor drops the socket or 30 s elapse.
//! argv[1] is not a mode. After the first buffer commit the client prints
//! `mapped` and, if argv[1] is set, writes that word to the path.

use std::env;
use std::io::{self, ErrorKind, Write};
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
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shell::xdg::{XdgShell, XdgSurface};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::raw::RawPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_output, delegate_registry, delegate_shm, delegate_xdg_shell,
    delegate_xdg_window,
};
use wayland_client::backend::WaylandError;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// 2.75 = 330/120. Used when wp_fractional_scale_v1 is present.
const FRACTIONAL_SCALE_120: u32 = 330;
/// Integer scale 3 when the fractional-scale global is missing.
const INTEGER_SCALE_120: u32 = 360;
/// Phone logical size if a configure reports 0.
const FALLBACK_W: u32 = 393;
const FALLBACK_H: u32 = 851;
const RUN_FOR: Duration = Duration::from_secs(30);

/// Opaque #ff00aa. On little-endian the bytes are B, G, R, A: `AA 00 FF FF`.
const COLOR: u32 = 0xFFFF_00AA;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-anim: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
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

    let mut app = App {
        compositor,
        shm,
        xdg,
        viewporter,
        fractional,
        output_state: OutputState::new(&globals, &qh),
        registry_state: RegistryState::new(&globals),
        window: None,
        viewport: None,
        frac: None,
        logical: None,
        scale_120: 0,
        presented: None,
        current: None,
        retired: Vec::new(),
        announced: false,
        exit: false,
        error: None,
    };
    app.scale_120 = app.base_scale();

    let surface = app.compositor.create_surface(&qh);
    let viewport = app.viewporter.get_viewport(&surface, &qh, ());
    let frac = app
        .fractional
        .as_ref()
        .map(|manager| manager.get_fractional_scale(&surface, &qh, ()));
    let window = app
        .xdg
        .create_window(surface, WindowDecorations::None, &qh);
    window.set_app_id("n9-anim");
    window.set_title("n9-anim");
    window.commit();
    app.window = Some(window);
    app.viewport = Some(viewport);
    app.frac = frac;

    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("roundtrip: {err}"))?;

    let pump = pump(&mut queue, &mut app);
    pump?;
    if let Some(err) = app.error {
        return Err(err);
    }
    if !app.announced {
        return Err("window was not mapped".into());
    }
    Ok(())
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
    if is_disconnect(&err) && app.announced {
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
    if disconnected && app.announced {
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

struct App {
    compositor: CompositorState,
    shm: Shm,
    xdg: XdgShell,
    viewporter: WpViewporter,
    fractional: Option<WpFractionalScaleManagerV1>,
    output_state: OutputState,
    registry_state: RegistryState,
    window: Option<Window>,
    viewport: Option<WpViewport>,
    frac: Option<WpFractionalScaleV1>,
    logical: Option<(u32, u32)>,
    scale_120: u32,
    /// Last committed (logical width, logical height, scale numerator over 120).
    presented: Option<(u32, u32, u32)>,
    current: Option<(RawPool, wl_buffer::WlBuffer)>,
    /// Previous pools stay alive so the compositor can release buffers.
    retired: Vec<(RawPool, wl_buffer::WlBuffer)>,
    announced: bool,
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

    fn paint(&mut self, qh: &QueueHandle<Self>) {
        if let Err(err) = self.try_paint(qh) {
            self.fail(err);
        }
    }

    fn try_paint(&mut self, qh: &QueueHandle<Self>) -> Result<(), String> {
        let Some(logical) = self.logical else {
            return Ok(());
        };
        let scale_120 = self.scale_120;
        let key = (logical.0, logical.1, scale_120);
        if self.presented == Some(key) {
            return Ok(());
        }
        let bw = scale_px(logical.0, scale_120);
        let bh = scale_px(logical.1, scale_120);
        if bw <= 0 || bh <= 0 || bw > 16_384 || bh > 16_384 {
            return Err(format!("buffer {bw}x{bh} is out of range"));
        }
        let buffer = self.make_buffer(bw, bh, qh)?;
        let fractional = self.fractional.is_some();
        {
            let window = self.window.as_ref().ok_or("window missing")?;
            let viewport = self.viewport.as_ref().ok_or("viewport missing")?;
            window.set_window_geometry(0, 0, logical.0, logical.1);
            viewport.set_destination(logical.0 as i32, logical.1 as i32);
            let surface = window.wl_surface().clone();
            if !fractional {
                if surface.version() < 3 {
                    return Err(
                        "wl_surface < 3 cannot set buffer scale and fractional scale is missing"
                            .into(),
                    );
                }
                surface.set_buffer_scale(3);
            }
            if surface.version() >= 4 {
                surface.damage_buffer(0, 0, bw, bh);
            } else {
                surface.damage(0, 0, logical.0 as i32, logical.1 as i32);
            }
            surface.frame(qh, surface.clone());
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
        }
        self.presented = Some(key);
        self.announce();
        Ok(())
    }

    fn make_buffer(
        &mut self,
        bw: i32,
        bh: i32,
        qh: &QueueHandle<Self>,
    ) -> Result<wl_buffer::WlBuffer, String> {
        let stride = bw * 4;
        let len = (stride as usize)
            .checked_mul(bh as usize)
            .ok_or("buffer allocation overflow")?;
        let mut pool = RawPool::new(len, &self.shm).map_err(|err| format!("shm pool: {err}"))?;
        {
            let mem = pool.mmap();
            let px = COLOR.to_ne_bytes();
            for chunk in mem[..len].chunks_exact_mut(4) {
                chunk.copy_from_slice(&px);
            }
        }
        let buffer = pool.create_buffer(0, bw, bh, stride, wl_shm::Format::Argb8888, (), qh);
        if let Some(old) = self.current.replace((pool, buffer.clone())) {
            self.retired.push(old);
        }
        Ok(buffer)
    }

    fn announce(&mut self) {
        if self.announced {
            return;
        }
        self.announced = true;
        println!("mapped");
        let _ = io::stdout().flush();
        if let Some(path) = env::args().nth(1) {
            if !path.starts_with('-') {
                let _ = std::fs::write(path, "mapped\n");
            }
        }
    }

    fn preferred_scale(&mut self, proxy: &WpFractionalScaleV1, scale: u32, qh: &QueueHandle<Self>) {
        if scale == 0 || self.frac.as_ref() != Some(proxy) || self.scale_120 == scale {
            return;
        }
        self.scale_120 = scale;
        if self.logical.is_some() {
            self.paint(qh);
        }
    }

    fn fail(&mut self, err: impl Into<String>) {
        if self.error.is_none() {
            self.error = Some(err.into());
        }
        self.exit = true;
    }
}

/// Buffer pixels for a logical length at `scale_120 / 120`, rounded halfway away from zero.
fn scale_px(logical: u32, scale_120: u32) -> i32 {
    let px = (u64::from(logical) * u64::from(scale_120) + 60) / 120;
    i32::try_from(px).unwrap_or(i32::MAX)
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

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        // Callback consumed. Do not commit: an empty commit would dirty the
        // compositor every refresh and spin the headless loop.
    }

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

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        if !self.announced {
            self.fail("window closed before the first frame");
        } else {
            self.exit = true;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let hinted = (
            configure.new_size.0.map(|v| v.get()).unwrap_or(0),
            configure.new_size.1.map(|v| v.get()).unwrap_or(0),
        );
        self.logical = Some((
            if hinted.0 == 0 { FALLBACK_W } else { hinted.0 },
            if hinted.1 == 0 { FALLBACK_H } else { hinted.1 },
        ));
        self.paint(qh);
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
        event: <WpFractionalScaleV1 as Proxy>::Event,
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
delegate_xdg_shell!(App);
delegate_xdg_window!(App);

wayland_client::delegate_noop!(App: ignore WpViewporter);
wayland_client::delegate_noop!(App: ignore WpViewport);
wayland_client::delegate_noop!(App: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
