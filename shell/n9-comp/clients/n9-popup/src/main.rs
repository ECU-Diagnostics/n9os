//! Toplevel plus one xdg popup, for the n9-comp positioner.
//!
//! Writes `popup-configured WxH+X,Y` or `popup-fail <reason>` to argv[1],
//! then stays up until the compositor drops the connection.
//! shm pixels are native-endian `0xAARRGGBB`.

use std::env;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{Event as FractionalScaleEvent, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner::{
    Anchor, ConstraintAdjustment, Gravity,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgShell, XdgSurface};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::raw::RawPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_output, delegate_registry, delegate_shm, delegate_xdg_popup,
    delegate_xdg_shell, delegate_xdg_window,
};
use wayland_client::backend::WaylandError;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_buffer, wl_callback, wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// 2.75 = 330/120 when wp_fractional_scale_v1 is present.
const FRACTIONAL_SCALE_120: u32 = 330;
/// Integer scale 3 when the fractional-scale global is missing.
const INTEGER_SCALE_120: u32 = 360;

const POPUP_W: i32 = 80;
const POPUP_H: i32 = 40;
/// #2244aa
const COLOR_TOPLEVEL: u32 = 0xFF22_44AA;
/// #ee3355
const COLOR_POPUP: u32 = 0xFFEE_3355;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() -> ExitCode {
    let report_path = match parse_args() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("n9-popup: {err}");
            return ExitCode::from(2);
        }
    };
    match run(&report_path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-popup: {err}");
            ExitCode::from(1)
        }
    }
}

fn run(report_path: &str) -> Result<(), String> {
    let result = session(report_path);
    if let Err(err) = &result {
        if !already_reported(report_path) {
            let _ = write_line(report_path, &fail_line(err));
        }
    }
    result
}

fn already_reported(path: &str) -> bool {
    fs::read_to_string(path)
        .map(|text| text.starts_with("popup-"))
        .unwrap_or(false)
}

fn session(report_path: &str) -> Result<(), String> {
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
        output: None,
        report_path: report_path.to_string(),
        reported: false,
        popup_spawned: false,
        slots: Vec::new(),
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
        let err = "no wl_output".to_string();
        app.fail(&err);
        return finish(&app, Err(err));
    }
    app.spawn_toplevel(&qh);

    let pumped = pump(&mut queue, &mut app);
    finish(&app, pumped)
}

fn finish(app: &App, pumped: Result<(), String>) -> Result<(), String> {
    if app.reported {
        return pumped;
    }
    let reason = app.error.clone().unwrap_or_else(|| match &pumped {
        Err(err) => err.clone(),
        Ok(()) if STOP.load(Ordering::SeqCst) => "terminated".to_string(),
        Ok(()) => "exited before popup configure".to_string(),
    });
    write_line(&app.report_path, &fail_line(&reason))?;
    Err(reason)
}

fn parse_args() -> Result<String, String> {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        usage();
        return Err("missing report path".into());
    };
    if args.next().is_some() || path == "-h" || path == "--help" {
        usage();
        if path == "-h" || path == "--help" {
            std::process::exit(0);
        }
        return Err("unexpected extra arguments".into());
    }
    Ok(path)
}

fn usage() {
    eprintln!(
        "\
usage: n9-popup REPORT_PATH

  REPORT_PATH   one line: popup-configured WxH+X,Y
                or popup-fail <reason>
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
        if app.exit || STOP.load(Ordering::SeqCst) {
            return Ok(());
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let ready = poll_fd(guard.connection_fd().as_raw_fd(), libc::POLLIN)
            .map_err(|err| format!("poll: {err}"))?;
        if !ready {
            drop(guard);
            if STOP.load(Ordering::SeqCst) {
                return Ok(());
            }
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
    if is_disconnect(&err) && app.reported {
        Ok(())
    } else if is_disconnect(&err) {
        Err("wayland connection closed before popup configure".into())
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
    if disconnected && app.reported {
        Ok(())
    } else if disconnected {
        Err("wayland connection closed before popup configure".into())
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

fn configured_line(w: i32, h: i32, x: i32, y: i32) -> String {
    format!("popup-configured {w}x{h}+{x},{y}")
}

fn fail_line(reason: &str) -> String {
    format!("popup-fail {}", sanitize(reason))
}

fn sanitize(reason: &str) -> String {
    let text = reason.replace(['\n', '\r'], " ");
    if text.is_empty() {
        "unknown".to_string()
    } else {
        text
    }
}

fn write_line(path: &str, line: &str) -> Result<(), String> {
    let mut file = fs::File::create(path).map_err(|err| format!("create {path}: {err}"))?;
    writeln!(file, "{line}").map_err(|err| format!("write {path}: {err}"))?;
    file.sync_all()
        .map_err(|err| format!("sync {path}: {err}"))?;
    Ok(())
}

enum Role {
    Toplevel(Window),
    Popup(Popup),
}

impl Role {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Role::Toplevel(window) => window.wl_surface(),
            Role::Popup(popup) => popup.wl_surface(),
        }
    }
}

struct Slot {
    role: Role,
    viewport: WpViewport,
    frac: Option<WpFractionalScaleV1>,
    color: u32,
    logical: Option<(u32, u32)>,
    scale_120: u32,
    pools: Vec<(RawPool, wl_buffer::WlBuffer)>,
    frame: Option<wl_callback::WlCallback>,
}

struct App {
    compositor: CompositorState,
    shm: Shm,
    xdg: XdgShell,
    viewporter: WpViewporter,
    fractional: Option<WpFractionalScaleManagerV1>,
    output_state: OutputState,
    registry_state: RegistryState,
    output: Option<wl_output::WlOutput>,
    report_path: String,
    reported: bool,
    popup_spawned: bool,
    slots: Vec<Slot>,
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

    fn fail(&mut self, reason: &str) {
        if self.error.is_none() {
            self.error = Some(reason.to_string());
        }
        if !self.reported {
            if let Err(err) = write_line(&self.report_path, &fail_line(reason)) {
                self.error = Some(format!("{reason}; {err}"));
            } else {
                self.reported = true;
            }
        }
        self.exit = true;
    }

    fn note_configure(&mut self, w: i32, h: i32, x: i32, y: i32) {
        if self.reported {
            return;
        }
        if let Err(err) = write_line(&self.report_path, &configured_line(w, h, x, y)) {
            self.fail(&format!("write report: {err}"));
            return;
        }
        self.reported = true;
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
        (393, 851)
    }

    fn spawn_toplevel(&mut self, qh: &QueueHandle<Self>) {
        let surface = self.prepare_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, ());
        let frac = self.fractional_for(&surface, qh);
        let window = self
            .xdg
            .create_window(surface, WindowDecorations::None, qh);
        window.set_app_id("n9-popup");
        window.set_title("popup");
        window.commit();
        self.slots.push(Slot {
            role: Role::Toplevel(window),
            viewport,
            frac,
            color: COLOR_TOPLEVEL,
            logical: None,
            scale_120: self.base_scale(),
            pools: Vec::new(),
            frame: None,
        });
    }

    fn spawn_popup(&mut self, qh: &QueueHandle<Self>) {
        let Some(parent) = self.toplevel_parent() else {
            self.fail("toplevel missing before popup");
            return;
        };
        let positioner = match XdgPositioner::new(&self.xdg) {
            Ok(positioner) => positioner,
            Err(err) => {
                self.fail(&format!("positioner: {err}"));
                return;
            }
        };
        positioner.set_size(POPUP_W, POPUP_H);
        positioner.set_anchor_rect(8, 8, 16, 16);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_constraint_adjustment(
            ConstraintAdjustment::SlideX
                | ConstraintAdjustment::SlideY
                | ConstraintAdjustment::FlipX
                | ConstraintAdjustment::FlipY,
        );
        let surface = self.prepare_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, ());
        let frac = self.fractional_for(&surface, qh);
        // Initial commit has no buffer. The toplevel buffer commit is already
        // queued ahead of get_popup, so the parent is mapped when this is read.
        let popup = match Popup::from_surface(
            Some(&parent),
            &positioner,
            qh,
            surface,
            &self.xdg,
        ) {
            Ok(popup) => popup,
            Err(err) => {
                self.fail(&format!("popup: {err}"));
                return;
            }
        };
        popup.wl_surface().commit();
        self.slots.push(Slot {
            role: Role::Popup(popup),
            viewport,
            frac,
            color: COLOR_POPUP,
            logical: None,
            scale_120: self.base_scale(),
            pools: Vec::new(),
            frame: None,
        });
    }

    fn toplevel_parent(
        &self,
    ) -> Option<
        smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_surface::XdgSurface,
    > {
        self.slots.iter().find_map(|slot| match &slot.role {
            Role::Toplevel(window) => Some(window.xdg_surface().clone()),
            Role::Popup(_) => None,
        })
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

    fn slot_of_surface(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.role.wl_surface() == surface)
    }

    fn on_toplevel_configure(
        &mut self,
        idx: usize,
        hinted: (u32, u32),
        qh: &QueueHandle<Self>,
    ) {
        let (ow, oh) = self.logical_output();
        let w = if hinted.0 == 0 { ow } else { hinted.0 };
        let h = if hinted.1 == 0 { oh } else { hinted.1 };
        self.slots[idx].logical = Some((w.max(1), h.max(1)));
        self.paint_slot(idx, qh);
        if !self.popup_spawned && self.error.is_none() {
            self.popup_spawned = true;
            self.spawn_popup(qh);
        }
    }

    fn on_popup_configure(&mut self, idx: usize, config: &PopupConfigure, qh: &QueueHandle<Self>) {
        self.note_configure(config.width, config.height, config.position.0, config.position.1);
        let w = if config.width > 0 { config.width } else { POPUP_W };
        let h = if config.height > 0 { config.height } else { POPUP_H };
        self.slots[idx].logical = Some((w as u32, h as u32));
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
            self.fail(&err);
        }
    }

    fn try_paint(&mut self, idx: usize, qh: &QueueHandle<Self>) -> Result<(), String> {
        let Some(logical) = self.slots[idx].logical else {
            return Ok(());
        };
        let scale_120 = self.slots[idx].scale_120;
        let bw = scale_px(logical.0, scale_120);
        let bh = scale_px(logical.1, scale_120);
        if bw <= 0 || bh <= 0 || bw > 16_384 || bh > 16_384 {
            return Err(format!("buffer {bw}x{bh} is out of range"));
        }
        let buffer = self.make_buffer(idx, bw, bh, qh)?;
        let fractional = self.fractional.is_some();
        let slot = &mut self.slots[idx];
        slot.viewport
            .set_destination(logical.0 as i32, logical.1 as i32);
        match &slot.role {
            Role::Toplevel(window) => window.set_window_geometry(0, 0, logical.0, logical.1),
            Role::Popup(popup) => popup.xdg_surface().set_window_geometry(
                0,
                0,
                logical.0 as i32,
                logical.1 as i32,
            ),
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
        let frame = surface.frame(qh, surface.clone());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        slot.frame = Some(frame);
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
            let mut mem = pool.mmap();
            fill_argb(&mut mem[..len], color);
        }
        let buffer = pool.create_buffer(0, bw, bh, stride, wl_shm::Format::Argb8888, (), qh);
        self.slots[idx].pools.push((pool, buffer.clone()));
        Ok(buffer)
    }
}

/// Buffer pixels for a logical length at `scale_120 / 120`, rounded halfway away from zero.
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

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(idx) = self.slot_of_surface(surface) {
            self.slots[idx].frame = None;
        }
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

    fn new_output(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if self.output.is_none() {
            self.output = Some(output);
        }
    }

    fn update_output(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_output::WlOutput,
    ) {
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.fail("window closed");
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
        self.on_toplevel_configure(idx, hinted, qh);
    }
}

impl PopupHandler for App {
    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        popup: &Popup,
        config: PopupConfigure,
    ) {
        let Some(idx) = self.slot_of_surface(popup.wl_surface()) else {
            self.fail("popup configure for an unknown surface");
            return;
        };
        self.on_popup_configure(idx, &config, qh);
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Popup) {
        if !self.reported {
            self.fail("popup dismissed");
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
delegate_xdg_popup!(App);

wayland_client::delegate_noop!(App: ignore WpViewporter);
wayland_client::delegate_noop!(App: ignore WpViewport);
wayland_client::delegate_noop!(App: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);

#[cfg(test)]
mod tests {
    use super::{configured_line, fail_line};

    #[test]
    fn configured_line_matches_the_probe_format() {
        assert_eq!(configured_line(80, 40, 8, 8), "popup-configured 80x40+8,8");
        assert_eq!(
            configured_line(80, 40, -3, 0),
            "popup-configured 80x40+-3,0"
        );
    }

    #[test]
    fn fail_line_is_single_line() {
        assert_eq!(fail_line("no parent"), "popup-fail no parent");
        assert_eq!(fail_line("a\nb"), "popup-fail a b");
    }
}
