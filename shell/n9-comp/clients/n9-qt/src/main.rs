//! Wayland probe for phone toplevel placement.
//!
//! ```text
//! n9-qt <report-path> app|dialog
//! ```
//!
//! `app` is one maximized toplevel. `dialog` is a child toplevel with a parent,
//! a 200×120 minimum size and the same window geometry. After configures settle,
//! the report is one line: `app|dialog W H max=0/1 full=0/1`.
//!
//! App ids are `n9-qt`, `n9-qt-parent` and `n9-qt-dialog` — not `n9-callui`
//! and not the telephony clients.

use std::env;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shell::xdg::{XdgShell, XdgSurface};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::{
    delegate_compositor, delegate_output, delegate_registry, delegate_xdg_shell, delegate_xdg_window,
};
use wayland_client::backend::WaylandError;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_surface};
use wayland_client::{Connection, EventQueue, QueueHandle};

const DIALOG_W: u32 = 200;
const DIALOG_H: u32 = 120;
const RUN_FOR: Duration = Duration::from_secs(3);
/// Quiet period after the last configure, so a follow-up configure wins.
const IDLE_AFTER: Duration = Duration::from_millis(150);

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-qt: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    install_signals();

    let conn = Connection::connect_to_env().map_err(|err| format!("connect: {err}"))?;
    let (globals, mut queue) = registry_queue_init::<Client>(&conn)
        .map_err(|err| format!("registry: {err}"))?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|err| format!("missing global wl_compositor: {err}"))?;
    let xdg = XdgShell::bind(&globals, &qh)
        .map_err(|err| format!("missing global xdg_wm_base: {err}"))?;
    let (parent, target) = spawn(&compositor, &xdg, &qh, args.mode);

    let mut client = Client {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        mode: args.mode,
        report_path: args.report,
        parent,
        target,
        latest: None,
        error: None,
    };
    // Keep the globals alive for the whole round trip. Windows borrow their ids.
    let _keep_globals = (compositor, xdg);

    let pumped = pump(&mut queue, &mut client);
    if let Some(err) = client.error.take() {
        return Err(err);
    }
    pumped?;
    write_report(&client)
}

struct Args {
    report: PathBuf,
    mode: Mode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    App,
    Dialog,
}

impl Mode {
    fn tag(self) -> &'static str {
        match self {
            Mode::App => "app",
            Mode::Dialog => "dialog",
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = env::args().skip(1);
    let Some(report) = args.next() else {
        usage();
        return Err("missing report path".into());
    };
    let Some(mode) = args.next() else {
        usage();
        return Err("missing mode".into());
    };
    if args.next().is_some() {
        usage();
        return Err("unexpected extra arguments".into());
    }
    if report.is_empty() || report == "-h" || report == "--help" {
        usage();
        return Err("missing report path".into());
    }
    let mode = match mode.as_str() {
        "app" => Mode::App,
        "dialog" => Mode::Dialog,
        other => {
            usage();
            return Err(format!("unknown mode `{other}`"));
        }
    };
    Ok(Args {
        report: PathBuf::from(report),
        mode,
    })
}

fn usage() {
    eprintln!(
        "\
usage: n9-qt <report-path> app|dialog

  app     xdg toplevel, set_maximized, write the configure
  dialog  child toplevel (parent + min size + window geometry)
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

fn spawn(
    compositor: &CompositorState,
    xdg: &XdgShell,
    qh: &QueueHandle<Client>,
    mode: Mode,
) -> (Option<Window>, Window) {
    match mode {
        Mode::App => {
            let window = new_window(compositor, xdg, qh, "n9-qt");
            window.set_maximized();
            window.commit();
            (None, window)
        }
        Mode::Dialog => {
            let parent = new_window(compositor, xdg, qh, "n9-qt-parent");
            parent.commit();
            let dialog = new_window(compositor, xdg, qh, "n9-qt-dialog");
            dialog.set_parent(Some(&parent));
            dialog.set_min_size(Some((DIALOG_W, DIALOG_H)));
            dialog.set_window_geometry(0, 0, DIALOG_W, DIALOG_H);
            dialog.commit();
            (Some(parent), dialog)
        }
    }
}

fn new_window(
    compositor: &CompositorState,
    xdg: &XdgShell,
    qh: &QueueHandle<Client>,
    app_id: &str,
) -> Window {
    let surface = compositor.create_surface(qh);
    let window = xdg.create_window(surface, WindowDecorations::None, qh);
    window.set_app_id(app_id);
    window.set_title(app_id);
    window
}

struct Seen {
    w: u32,
    h: u32,
    maximized: bool,
    fullscreen: bool,
}

struct Client {
    registry_state: RegistryState,
    output_state: OutputState,
    mode: Mode,
    report_path: PathBuf,
    parent: Option<Window>,
    target: Window,
    latest: Option<Seen>,
    error: Option<String>,
}

fn write_report(client: &Client) -> Result<(), String> {
    let Some(seen) = client.latest.as_ref() else {
        return Err("no xdg configure".into());
    };
    let max = u8::from(seen.maximized);
    let full = u8::from(seen.fullscreen);
    let line = format!(
        "{} {} {} max={max} full={full}\n",
        client.mode.tag(),
        seen.w,
        seen.h
    );
    std::fs::write(&client.report_path, line).map_err(|err| format!("report: {err}"))
}

fn pump(queue: &mut EventQueue<Client>, client: &mut Client) -> Result<(), String> {
    let deadline = Instant::now() + RUN_FOR;
    loop {
        if STOP.load(Ordering::SeqCst) {
            return idle_result(client, "interrupted before configure");
        }
        if Instant::now() >= deadline {
            return idle_result(client, "timed out waiting for configure");
        }
        if let Err(err) = queue.dispatch_pending(client) {
            return if client.latest.is_some() {
                Ok(())
            } else {
                Err(format!("dispatch: {err}"))
            };
        }
        if client.error.is_some() {
            return Ok(());
        }
        if let Err(err) = flush_queue(queue, deadline) {
            return if client.latest.is_some() {
                Ok(())
            } else {
                Err(format!("flush: {err}"))
            };
        }
        let idle = client.latest.is_some();
        let timeout = wait_budget(deadline, idle);
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let ready = poll_fd(guard.connection_fd().as_raw_fd(), libc::POLLIN, timeout)
            .map_err(|err| format!("poll: {err}"))?;
        if !ready {
            return idle_result(client, "timed out waiting for configure");
        }
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
            Err(WaylandError::Io(_)) if client.latest.is_some() => return Ok(()),
            Err(WaylandError::Io(err)) => return Err(format!("wayland read: {err}")),
            Err(_) if client.latest.is_some() => return Ok(()),
            Err(err) => return Err(format!("wayland read: {err}")),
        }
    }
}

fn idle_result(client: &Client, waiting: &str) -> Result<(), String> {
    if client.latest.is_some() {
        Ok(())
    } else if STOP.load(Ordering::SeqCst) {
        Err("interrupted before configure".into())
    } else {
        Err(waiting.into())
    }
}

fn wait_budget(deadline: Instant, idle: bool) -> Duration {
    let until_deadline = deadline.saturating_duration_since(Instant::now());
    if idle {
        IDLE_AFTER.min(until_deadline)
    } else {
        until_deadline
    }
}

fn flush_queue(queue: &EventQueue<Client>, deadline: Instant) -> io::Result<()> {
    loop {
        match queue.flush() {
            Ok(()) => return Ok(()),
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {
                if !poll_fd(queue.as_fd().as_raw_fd(), libc::POLLOUT, wait_budget(deadline, false))?
                {
                    return Ok(());
                }
            }
            Err(WaylandError::Io(err)) => return Err(err),
            Err(err) => return Err(io::Error::new(ErrorKind::Other, err.to_string())),
        }
    }
}

fn poll_fd(fd: i32, events: libc::c_short, timeout: Duration) -> io::Result<bool> {
    if STOP.load(Ordering::SeqCst) {
        return Ok(false);
    }
    let timeout_ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    let mut pollfd = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    loop {
        let rc = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                if STOP.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                continue;
            }
            return Err(err);
        }
        return Ok(rc > 0);
    }
}

impl CompositorHandler for Client {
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

impl WindowHandler for Client {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        if window != &self.target {
            return;
        }
        if self.latest.is_none() && self.error.is_none() {
            self.error = Some("window closed before configure".into());
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        if self.parent.as_ref().is_some_and(|parent| parent == window) {
            return;
        }
        if window != &self.target {
            return;
        }
        self.latest = Some(Seen {
            w: configure.new_size.0.map(|v| v.get()).unwrap_or(0),
            h: configure.new_size.1.map(|v| v.get()).unwrap_or(0),
            maximized: configure.is_maximized(),
            fullscreen: configure.is_fullscreen(),
        });
    }
}

impl OutputHandler for Client {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ProvidesRegistryState for Client {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![];
}

delegate_compositor!(Client);
delegate_output!(Client);
delegate_registry!(Client);
delegate_xdg_shell!(Client);
delegate_xdg_window!(Client);
