//! Wayland client that maps one toplevel and closes it through foreign-toplevel.
//!
//! `n9-ftm <file>` stays up until it is killed, so the compositor's close can be
//! delivered. The file is written once the matching handle has been closed.

use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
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
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{Event as HandleEvent, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, Event as ManagerEvent, ZwlrForeignToplevelManagerV1},
};

const APP_ID: &str = "n9.demo";
const TITLE: &str = "N9Demo";
const COLOR: u32 = 0xFFA8_C7FA;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-ftm: {err}");
            std::process::ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let path = parse_args()?;
    install_signals();

    let conn = Connection::connect_to_env().map_err(|err| format!("connect: {err}"))?;
    let (globals, mut queue) =
        registry_queue_init::<App>(&conn).map_err(|err| format!("registry: {err}"))?;
    let qh = queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|err| format!("missing global wl_compositor: {err}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|err| format!("missing global wl_shm: {err}"))?;
    let xdg = XdgShell::bind(&globals, &qh)
        .map_err(|err| format!("missing global xdg_wm_base: {err}"))?;
    let ftm: ZwlrForeignToplevelManagerV1 = globals
        .bind(&qh, 1..=3, ())
        .map_err(|err| format!("missing global zwlr_foreign_toplevel_manager_v1: {err}"))?;

    let mut app = App {
        compositor,
        shm,
        xdg,
        ftm,
        output_state: OutputState::new(&globals, &qh),
        registry_state: RegistryState::new(&globals),
        window: None,
        pools: Vec::new(),
        report_path: path,
        toplevels: Vec::new(),
        reported: false,
        exit: false,
        error: None,
    };

    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("roundtrip: {err}"))?;
    app.spawn_window(&qh);
    pump(&mut queue, &mut app)?;
    if let Some(err) = app.error {
        if !app.reported {
            return Err(err);
        }
    }
    Ok(())
}

fn parse_args() -> Result<PathBuf, String> {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        return Err("usage: n9-ftm <file>".into());
    };
    if args.next().is_some() {
        return Err("usage: n9-ftm <file>".into());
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
    loop {
        if STOP.load(Ordering::SeqCst) || app.exit {
            return Ok(());
        }
        if let Err(err) = queue.dispatch_pending(app) {
            return dispatch_result(app, err);
        }
        if app.exit || STOP.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Err(err) = flush_queue(queue) {
            return io_result(app, err);
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let ready = poll_in(guard.connection_fd().as_raw_fd()).map_err(|err| format!("poll: {err}"))?;
        if !ready {
            drop(guard);
            continue;
        }
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
            Err(WaylandError::Io(err)) => return io_result(app, err),
            Err(err) => {
                if app.reported && disconnect_text(&err.to_string()) {
                    return Ok(());
                }
                return Err(format!("wayland read: {err}"));
            }
        }
    }
}

fn flush_queue(queue: &EventQueue<App>) -> io::Result<()> {
    loop {
        match queue.flush() {
            Ok(()) => return Ok(()),
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {
                if !poll_out(queue.as_fd().as_raw_fd())? {
                    return Ok(());
                }
            }
            Err(WaylandError::Io(err)) => return Err(err),
            Err(err) => return Err(io::Error::new(ErrorKind::Other, err.to_string())),
        }
    }
}

fn poll_in(fd: i32) -> io::Result<bool> {
    poll_fd(fd, libc::POLLIN)
}

fn poll_out(fd: i32) -> io::Result<bool> {
    poll_fd(fd, libc::POLLOUT)
}

fn poll_fd(fd: i32, events: libc::c_short) -> io::Result<bool> {
    loop {
        if STOP.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let mut pollfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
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
    if disconnect_io(&err) && app.reported {
        Ok(())
    } else if disconnect_io(&err) {
        Err("wayland connection closed before close was sent".into())
    } else {
        Err(format!("wayland io: {err}"))
    }
}

fn dispatch_result(app: &App, err: wayland_client::DispatchError) -> Result<(), String> {
    let text = err.to_string();
    if disconnect_text(&text) && app.reported {
        Ok(())
    } else if disconnect_text(&text) {
        Err("wayland connection closed before close was sent".into())
    } else {
        Err(format!("dispatch: {text}"))
    }
}

fn disconnect_io(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::BrokenPipe
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof
    )
}

fn disconnect_text(text: &str) -> bool {
    text.contains("Broken pipe")
        || text.contains("Connection reset")
        || text.contains("Connection aborted")
        || text.contains("unexpected EOF")
        || text.contains("connection closed")
}

struct Seen {
    handle: ZwlrForeignToplevelHandleV1,
    title: String,
    app_id: String,
    states: Option<String>,
    close_sent: bool,
}

struct App {
    compositor: CompositorState,
    shm: Shm,
    xdg: XdgShell,
    /// Bound for the process lifetime; dropping it would destroy the manager.
    #[allow(dead_code)]
    ftm: ZwlrForeignToplevelManagerV1,
    output_state: OutputState,
    registry_state: RegistryState,
    window: Option<Window>,
    pools: Vec<(RawPool, wl_buffer::WlBuffer)>,
    report_path: PathBuf,
    toplevels: Vec<Seen>,
    reported: bool,
    exit: bool,
    error: Option<String>,
}

impl App {
    fn spawn_window(&mut self, qh: &QueueHandle<Self>) {
        let surface = self.compositor.create_surface(qh);
        let window = self.xdg.create_window(surface, WindowDecorations::None, qh);
        window.set_app_id(APP_ID);
        window.set_title(TITLE);
        window.commit();
        self.window = Some(window);
    }

    fn paint(&mut self, window: &Window, hinted: (u32, u32), qh: &QueueHandle<Self>) -> Result<(), String> {
        let (bw, bh) = buffer_size(hinted);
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
        window.set_window_geometry(0, 0, bw as u32, bh as u32);
        let surface = window.wl_surface();
        if surface.version() >= 4 {
            surface.damage_buffer(0, 0, bw, bh);
        } else {
            surface.damage(0, 0, bw, bh);
        }
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.pools.push((pool, buffer));
        Ok(())
    }

    fn fail(&mut self, err: impl Into<String>) {
        if self.error.is_none() {
            self.error = Some(err.into());
        }
        self.exit = true;
    }

    fn note_handle(&mut self, handle: &ZwlrForeignToplevelHandleV1) -> &mut Seen {
        if let Some(idx) = self.toplevels.iter().position(|seen| &seen.handle == handle) {
            return &mut self.toplevels[idx];
        }
        self.toplevels.push(Seen {
            handle: handle.clone(),
            title: String::new(),
            app_id: String::new(),
            states: None,
            close_sent: false,
        });
        self.toplevels.last_mut().unwrap()
    }

    fn maybe_close(&mut self, handle: &ZwlrForeignToplevelHandleV1, conn: &Connection) {
        let Some(idx) = self.toplevels.iter().position(|seen| &seen.handle == handle) else {
            return;
        };
        if self.toplevels[idx].close_sent || self.toplevels[idx].app_id != APP_ID {
            return;
        }
        if self.toplevels[idx].title.is_empty() || self.toplevels[idx].states.is_none() {
            return;
        }
        let title = self.toplevels[idx].title.clone();
        let app_id = self.toplevels[idx].app_id.clone();
        let states = self.toplevels[idx].states.clone().unwrap_or_default();
        self.toplevels[idx].handle.close();
        self.toplevels[idx].close_sent = true;
        match conn.flush() {
            Ok(()) => {}
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) => {
                self.fail(format!("flush: {err}"));
                return;
            }
        }
        let line = format!("ftm app_id={app_id} title={title} close-sent states={states}\n");
        if let Err(err) = fs::write(&self.report_path, line) {
            self.fail(format!("write {}: {err}", self.report_path.display()));
            return;
        }
        self.reported = true;
    }
}

fn buffer_size(hinted: (u32, u32)) -> (i32, i32) {
    let w = if hinted.0 == 0 { 64 } else { hinted.0.min(4096) };
    let h = if hinted.1 == 0 { 64 } else { hinted.1.min(4096) };
    (w as i32, h as i32)
}

/// Native-endian u32 values from `zwlr_foreign_toplevel_handle_v1.state`.
fn state_names(bytes: &[u8]) -> String {
    let mut names = Vec::new();
    for chunk in bytes.chunks_exact(4) {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(chunk);
        let name = match u32::from_ne_bytes(buf) {
            0 => "maximized",
            1 => "minimized",
            2 => "activated",
            3 => "fullscreen",
            _ => continue,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(",")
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
        // Stay mapped until the process is killed so this close can be read.
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let hinted = (
            configure.new_size.0.map(|v| v.get()).unwrap_or(0),
            configure.new_size.1.map(|v| v.get()).unwrap_or(0),
        );
        if let Err(err) = self.paint(window, hinted, qh) {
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

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: ManagerEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ManagerEvent::Toplevel { toplevel } = event {
            state.note_handle(&toplevel);
        }
    }

    wayland_client::event_created_child!(App, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for App {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: HandleEvent,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            HandleEvent::Title { title } => state.note_handle(handle).title = title,
            HandleEvent::AppId { app_id } => state.note_handle(handle).app_id = app_id,
            HandleEvent::State { state: bytes } => {
                state.note_handle(handle).states = Some(state_names(&bytes));
            }
            HandleEvent::Done => state.maybe_close(handle, conn),
            HandleEvent::Closed => {}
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

wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
