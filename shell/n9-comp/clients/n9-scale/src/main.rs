//! Probe for n9-comp output scale.
//!
//! Binds `wl_output` and `wp_fractional_scale_v1`, maps a tiny xdg toplevel,
//! and stays up until SIGINT/SIGTERM. `argv[1]` is overwritten with one line
//! `output-scale=N preferred=N`. `preferred` is the protocol value in 120ths
//! (2.75 → 330), not the f64 factor. The client does not set `buffer_scale`
//! or a viewport; that is the shell's job.

use std::env;
use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{Event as FractionalScaleEvent, WpFractionalScaleV1},
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shell::xdg::XdgShell;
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

const BUF: i32 = 4;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-scale: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let path = parse_args()?;
    install_signals();

    let conn = Connection::connect_to_env().map_err(|err| format!("connect: {err}"))?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)
        .map_err(|err| format!("registry: {err}"))?;
    let qh = queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|err| format!("missing wl_compositor: {err}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|err| format!("missing wl_shm: {err}"))?;
    let xdg = XdgShell::bind(&globals, &qh).map_err(|err| format!("missing xdg_wm_base: {err}"))?;
    let fractional_manager: WpFractionalScaleManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .map_err(|err| format!("missing wp_fractional_scale_manager_v1: {err}"))?;

    let mut app = App {
        compositor,
        shm,
        xdg,
        fractional_manager,
        window: None,
        fractional: None,
        pool: None,
        buffer: None,
        output_state: OutputState::new(&globals, &qh),
        registry_state: RegistryState::new(&globals),
        path,
        output_scale: None,
        preferred: None,
        published: None,
        exit: false,
        error: None,
    };

    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("roundtrip: {err}"))?;
    if app.output_state.outputs().next().is_none() {
        return Err("no wl_output".into());
    }
    app.spawn(&qh)?;
    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("roundtrip: {err}"))?;

    pump(&mut queue, &mut app)?;
    if let Some(err) = app.error {
        return Err(err);
    }
    Ok(())
}

fn parse_args() -> Result<PathBuf, String> {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        return Err("usage: n9-scale <file>".into());
    };
    if args.next().is_some() {
        return Err("usage: n9-scale <file>".into());
    }
    if path == "-h" || path == "--help" {
        return Err("usage: n9-scale <file>\nwrites: output-scale=N preferred=N".into());
    }
    Ok(PathBuf::from(path))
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
    // Stored only so the proxies stay alive. Touch them once so that is a real read.
    keep_proxies(app);
    loop {
        if STOP.load(Ordering::SeqCst) || app.exit {
            return Ok(());
        }
        if let Err(err) = queue.dispatch_pending(app) {
            return dispatch_result(app, err);
        }
        if STOP.load(Ordering::SeqCst) || app.exit {
            return Ok(());
        }
        if let Err(err) = flush_queue(queue) {
            return io_result(app, err);
        }
        if STOP.load(Ordering::SeqCst) || app.exit {
            return Ok(());
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let ready = poll_fd(guard.connection_fd().as_raw_fd(), libc::POLLIN)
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

fn flush_queue(queue: &EventQueue<App>) -> io::Result<()> {
    loop {
        if STOP.load(Ordering::SeqCst) {
            return Ok(());
        }
        match queue.flush() {
            Ok(()) => return Ok(()),
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {
                if !poll_fd(queue.as_fd().as_raw_fd(), libc::POLLOUT)? {
                    return Ok(());
                }
            }
            Err(WaylandError::Io(err)) => return Err(err),
            Err(err) => return Err(io::Error::new(ErrorKind::Other, err.to_string())),
        }
    }
}

fn poll_fd(fd: i32, events: libc::c_short) -> io::Result<bool> {
    loop {
        if STOP.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let mut pollfd = libc::pollfd { fd, events, revents: 0 };
        let rc = unsafe { libc::poll(&mut pollfd, 1, -1) };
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
    if is_disconnect(&err) && app.published.is_some() {
        Ok(())
    } else if is_disconnect(&err) {
        Err("wayland connection closed before scale was reported".into())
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
    if disconnected && app.published.is_some() {
        Ok(())
    } else if disconnected {
        Err("wayland connection closed before scale was reported".into())
    } else {
        Err(format!("dispatch: {text}"))
    }
}

fn keep_proxies(app: &App) {
    let _ = (&app.window, &app.fractional, &app.pool, &app.buffer);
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
    fractional_manager: WpFractionalScaleManagerV1,
    /// Strong handle. Dropping the last one destroys the xdg window.
    window: Option<Window>,
    /// Strong handle. Dropping it destroys `wp_fractional_scale_v1`.
    fractional: Option<WpFractionalScaleV1>,
    /// Declared before `pool` so the buffer is destroyed first.
    buffer: Option<wl_buffer::WlBuffer>,
    pool: Option<RawPool>,
    output_state: OutputState,
    registry_state: RegistryState,
    path: PathBuf,
    output_scale: Option<i32>,
    preferred: Option<u32>,
    published: Option<String>,
    exit: bool,
    error: Option<String>,
}

impl App {
    fn spawn(&mut self, qh: &QueueHandle<Self>) -> Result<(), String> {
        let surface = self.compositor.create_surface(qh);
        let fractional = self
            .fractional_manager
            .get_fractional_scale(&surface, qh, ());
        let window = self
            .xdg
            .create_window(surface, WindowDecorations::None, qh);
        window.set_app_id("n9-scale");
        window.set_title("n9-scale");
        window.commit();
        self.fractional = Some(fractional);
        self.window = Some(window);
        Ok(())
    }

    fn note_output(&mut self, output: &wl_output::WlOutput) {
        let Some(info) = self.output_state.info(output) else {
            return;
        };
        if self.output_scale == Some(info.scale_factor) {
            return;
        }
        self.output_scale = Some(info.scale_factor);
        println!("wl_output.scale={}", info.scale_factor);
        let _ = std::io::stdout().flush();
        self.publish();
    }

    fn on_preferred(&mut self, scale: u32) {
        if self.preferred == Some(scale) {
            return;
        }
        self.preferred = Some(scale);
        println!("preferred_scale={scale}");
        let _ = std::io::stdout().flush();
        self.publish();
    }

    fn publish(&mut self) {
        let (Some(output_scale), Some(preferred)) = (self.output_scale, self.preferred) else {
            return;
        };
        let line = format!("output-scale={output_scale} preferred={preferred}\n");
        if self.published.as_deref() == Some(line.as_str()) {
            return;
        }
        if let Err(err) = std::fs::write(&self.path, line.as_bytes()) {
            self.fail(format!("write {}: {err}", self.path.display()));
            return;
        }
        self.published = Some(line);
        println!("output-scale={output_scale} preferred={preferred}");
        let _ = std::io::stdout().flush();
    }

    fn paint(&mut self, window: &Window, qh: &QueueHandle<Self>) -> Result<(), String> {
        if self.buffer.is_none() {
            self.make_buffer(qh)?;
        }
        let Some(buffer) = &self.buffer else {
            return Err("buffer missing".into());
        };
        window.attach(Some(buffer), 0, 0);
        let surface = window.wl_surface();
        if surface.version() >= 4 {
            surface.damage_buffer(0, 0, BUF, BUF);
        } else {
            surface.damage(0, 0, BUF, BUF);
        }
        window.commit();
        Ok(())
    }

    fn make_buffer(&mut self, qh: &QueueHandle<Self>) -> Result<(), String> {
        let stride = BUF * 4;
        let len = (stride * BUF) as usize;
        let mut pool = RawPool::new(len, &self.shm).map_err(|err| format!("shm pool: {err}"))?;
        {
            let mem = pool.mmap();
            let px = 0xFF3D_AEE9u32.to_ne_bytes();
            for chunk in mem[..len].chunks_exact_mut(4) {
                chunk.copy_from_slice(&px);
            }
        }
        let buffer = pool.create_buffer(0, BUF, BUF, stride, wl_shm::Format::Argb8888, (), qh);
        self.pool = Some(pool);
        self.buffer = Some(buffer);
        Ok(())
    }

    fn fail(&mut self, err: impl Into<String>) {
        if self.error.is_none() {
            self.error = Some(err.into());
        }
        self.exit = true;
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
        self.note_output(&output);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.note_output(&output);
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {}

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        window: &Window,
        _: WindowConfigure,
        _: u32,
    ) {
        if let Err(err) = self.paint(window, qh) {
            self.fail(err);
        }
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
        _: &WpFractionalScaleV1,
        event: <WpFractionalScaleV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let FractionalScaleEvent::PreferredScale { scale } = event {
            state.on_preferred(scale);
        }
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_registry!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);

wayland_client::delegate_noop!(App: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
