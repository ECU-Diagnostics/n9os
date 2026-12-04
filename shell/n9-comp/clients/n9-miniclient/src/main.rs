//! Tiny Wayland client for the n9-comp headless stand.
//!
//! shm pixels are native-endian `u32` words `0xAARRGGBB` (Wayland ARGB8888 /
//! DRM). On little-endian the bytes in memory are B, G, R, A. Opaque red
//! (255, 0, 0, 255) is `0xFFFF0000`, which is the byte sequence `00 00 FF FF`.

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
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
    SessionLockSurfaceConfigure,
};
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
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_session_lock,
    delegate_shm, delegate_xdg_shell, delegate_xdg_window,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_surface};
use wayland_client::backend::WaylandError;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// 2.75 = 330/120. Used when wp_fractional_scale_v1 is present.
const FRACTIONAL_SCALE_120: u32 = 330;
/// Integer scale 3 when the fractional-scale global is missing.
const INTEGER_SCALE_120: u32 = 360;
const RUN_FOR: Duration = Duration::from_secs(30);

// Native-endian 0xAARRGGBB.
const COLOR_BG: u32 = 0xFF11_1318;
const COLOR_TOP: u32 = 0xFF1B_1B1F;
const COLOR_BOTTOM: u32 = 0xFF2B_2D31;
const COLOR_APP: u32 = 0xFFA8_C7FA;
const COLOR_LOCK: u32 = 0xFF1A_237E;
const COLOR_CALL: u32 = 0xFFFF_B4AB;
const COLOR_HOME: u32 = 0xFF93_A1AD;
const COLOR_BODY: u32 = 0xFFFC_FCFC;
const COLOR_LINE: u32 = 0xFFDE_E0E2;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-miniclient: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let mode = parse_args()?;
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
    let layer_shell = if matches!(mode, Mode::Scene | Mode::Apps) {
        Some(
            LayerShell::bind(&globals, &qh)
                .map_err(|err| format!("missing global zwlr_layer_shell_v1: {err}"))?,
        )
    } else {
        None
    };
    let session_lock_state = SessionLockState::new(&globals, &qh);

    let mut app = App {
        compositor,
        shm,
        xdg,
        viewporter,
        fractional,
        layer_shell,
        session_lock_state,
        session_lock: None,
        output_state: OutputState::new(&globals, &qh),
        registry_state: RegistryState::new(&globals),
        output: None,
        slots: Vec::new(),
        mode,
        lock_ready: false,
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

    match app.mode {
        Mode::Scene => app.spawn_scene(&qh),
        Mode::Apps => app.spawn_apps(&qh),
        Mode::LockCall => {
            let lock = app
                .session_lock_state
                .lock(&qh)
                .map_err(|err| format!("missing global ext_session_lock_manager_v1: {err}"))?;
            app.session_lock = Some(lock);
        }
    }

    let pump = pump(&mut queue, &mut app);
    if let Some(lock) = app.session_lock.take() {
        if lock.is_locked() {
            lock.unlock();
            let _ = queue.flush();
        }
    }
    pump?;
    if let Some(err) = app.error {
        return Err(err);
    }
    Ok(())
}

fn parse_args() -> Result<Mode, String> {
    let mut args = env::args().skip(1);
    let Some(arg) = args.next() else {
        return Ok(Mode::Scene);
    };
    if args.next().is_some() {
        usage();
        return Err("unexpected extra arguments".into());
    }
    match arg.as_str() {
        "scene" => Ok(Mode::Scene),
        "lock-call" => Ok(Mode::LockCall),
        "apps" => Ok(Mode::Apps),
        "-h" | "--help" => {
            usage();
            std::process::exit(0);
        }
        _ => {
            usage();
            Err(format!("unknown mode `{arg}`"))
        }
    }
}

fn usage() {
    eprintln!(
        "\
usage: n9-miniclient [scene|lock-call|apps]

  scene       layer-shell bars plus xdg toplevel app_id n9-demo (default)
  lock-call   ext-session-lock plus xdg toplevel app_id n9-callui
  apps        light home bars plus three toplevels (multitasking stand);
              closing one window destroys only that window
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
            deadline.saturating_duration_since(Instant::now()).as_millis(),
        )
        .unwrap_or(i32::MAX);
        let mut pollfd = libc::pollfd { fd, events, revents: 0 };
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Scene,
    LockCall,
    Apps,
}

#[derive(Clone, Copy)]
enum Kind {
    Background,
    TopBar,
    BottomBar,
    App,
    Callui,
    Lock,
}

#[derive(Clone, Copy)]
enum Paint {
    Solid(u32),
    Callui,
    /// Light body with a coloured 56 dp header and a stripe pattern.
    App(u32),
}

enum Role {
    Layer(LayerSurface),
    Window(Window),
    Lock(SessionLockSurface),
}

impl Role {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Role::Layer(layer) => layer.wl_surface(),
            Role::Window(window) => window.wl_surface(),
            Role::Lock(lock) => lock.wl_surface(),
        }
    }
}

struct Slot {
    role: Role,
    viewport: WpViewport,
    frac: Option<WpFractionalScaleV1>,
    kind: Kind,
    paint: Paint,
    logical: Option<(u32, u32)>,
    scale_120: u32,
    /// (logical width, logical height, scale numerator over 120) last committed.
    presented: Option<(u32, u32, u32)>,
    current: Option<(RawPool, wl_buffer::WlBuffer)>,
    /// Previous pools stay alive so the compositor can release buffers.
    retired: Vec<(RawPool, wl_buffer::WlBuffer)>,
}

struct App {
    compositor: CompositorState,
    shm: Shm,
    xdg: XdgShell,
    viewporter: WpViewporter,
    fractional: Option<WpFractionalScaleManagerV1>,
    layer_shell: Option<LayerShell>,
    session_lock_state: SessionLockState,
    session_lock: Option<SessionLock>,
    output_state: OutputState,
    registry_state: RegistryState,
    output: Option<wl_output::WlOutput>,
    slots: Vec<Slot>,
    mode: Mode,
    lock_ready: bool,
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

    fn resolve_size(&self, kind: Kind, hinted: (u32, u32)) -> (u32, u32) {
        let (ow, oh) = self.logical_output();
        let w = if hinted.0 == 0 { ow } else { hinted.0 };
        let h = match kind {
            Kind::TopBar if hinted.1 == 0 => 30,
            Kind::BottomBar if hinted.1 == 0 => 20,
            _ if hinted.1 == 0 => oh,
            _ => hinted.1,
        };
        (w.max(1), h.max(1))
    }

    fn spawn_scene(&mut self, qh: &QueueHandle<Self>) {
        self.spawn_layer(
            qh,
            Layer::Background,
            Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            0,
            0,
            0,
            "n9-bg",
            Kind::Background,
            Paint::Solid(COLOR_BG),
        );
        self.spawn_layer(
            qh,
            Layer::Top,
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            30,
            0,
            30,
            "n9-top",
            Kind::TopBar,
            Paint::Solid(COLOR_TOP),
        );
        self.spawn_layer(
            qh,
            Layer::Bottom,
            Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            20,
            0,
            20,
            "n9-bottom",
            Kind::BottomBar,
            Paint::Solid(COLOR_BOTTOM),
        );
        self.spawn_window(qh, "n9-demo", "demo", Kind::App, Paint::Solid(COLOR_APP));
    }

    /// Стенд многозадачности: светлый дом и три окна разных цветов.
    fn spawn_apps(&mut self, qh: &QueueHandle<Self>) {
        self.spawn_layer(
            qh,
            Layer::Background,
            Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            0,
            0,
            0,
            "n9-bg",
            Kind::Background,
            Paint::Solid(COLOR_HOME),
        );
        self.spawn_layer(
            qh,
            Layer::Top,
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            30,
            0,
            30,
            "n9-top",
            Kind::TopBar,
            Paint::Solid(COLOR_TOP),
        );
        self.spawn_window(qh, "org.n9.demo.mail", "Почта", Kind::App, Paint::App(0xFF1D_99F3));
        self.spawn_window(qh, "org.n9.demo.notes", "Заметки", Kind::App, Paint::App(0xFF27_AE60));
        self.spawn_window(qh, "org.n9.demo.music", "Музыка", Kind::App, Paint::App(0xFFDA_4453));
    }

    fn spawn_layer(
        &mut self,
        qh: &QueueHandle<Self>,
        layer: Layer,
        anchor: Anchor,
        exclusive: i32,
        width: u32,
        height: u32,
        namespace: &str,
        kind: Kind,
        paint: Paint,
    ) {
        let Some(output) = self.output.clone() else {
            self.fail("no wl_output");
            return;
        };
        if self.layer_shell.is_none() {
            self.fail("layer shell is not bound");
            return;
        }
        let surface = self.prepare_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, ());
        let frac = self.fractional_for(&surface, qh);
        let layer = self
            .layer_shell
            .as_ref()
            .unwrap()
            .create_layer_surface(qh, surface, layer, Some(namespace), Some(&output));
        layer.set_anchor(anchor);
        layer.set_exclusive_zone(exclusive);
        layer.set_size(width, height);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.push_slot(Role::Layer(layer), viewport, frac, kind, paint);
    }

    fn spawn_window(
        &mut self,
        qh: &QueueHandle<Self>,
        app_id: &str,
        title: &str,
        kind: Kind,
        paint: Paint,
    ) {
        let surface = self.prepare_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, ());
        let frac = self.fractional_for(&surface, qh);
        let window = self.xdg.create_window(surface, WindowDecorations::None, qh);
        window.set_app_id(app_id);
        window.set_title(title);
        window.commit();
        self.push_slot(Role::Window(window), viewport, frac, kind, paint);
    }

    fn ensure_lock_surfaces(&mut self, qh: &QueueHandle<Self>) {
        if self.mode != Mode::LockCall || self.lock_ready {
            return;
        }
        let Some(lock) = self.session_lock.clone() else {
            return;
        };
        if !lock.is_locked() {
            return;
        }
        let Some(output) = self.output.clone() else {
            return;
        };
        self.lock_ready = true;
        let surface = self.prepare_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, ());
        let frac = self.fractional_for(&surface, qh);
        let lock_surface = lock.create_lock_surface(surface, &output, qh);
        self.push_slot(
            Role::Lock(lock_surface),
            viewport,
            frac,
            Kind::Lock,
            Paint::Solid(COLOR_LOCK),
        );
        self.spawn_window(qh, "n9-callui", "call", Kind::Callui, Paint::Callui);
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
        kind: Kind,
        paint: Paint,
    ) {
        self.slots.push(Slot {
            role,
            viewport,
            frac,
            kind,
            paint,
            logical: None,
            scale_120: self.base_scale(),
            presented: None,
            current: None,
            retired: Vec::new(),
        });
    }

    fn slot_of_surface(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.slots.iter().position(|slot| slot.role.wl_surface() == surface)
    }

    fn on_configure(&mut self, idx: usize, hinted: (u32, u32), qh: &QueueHandle<Self>) {
        let kind = self.slots[idx].kind;
        let size = self.resolve_size(kind, hinted);
        self.slots[idx].logical = Some(size);
        self.paint_slot(idx, qh);
    }

    fn preferred_scale(&mut self, proxy: &WpFractionalScaleV1, scale: u32, qh: &QueueHandle<Self>) {
        if scale == 0 {
            return;
        }
        let Some(idx) = self.slots.iter().position(|slot| slot.frac.as_ref() == Some(proxy)) else {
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
            None => self.make_buffer(idx, bw, bh, logical, scale_120, qh)?,
        };

        let fractional = self.fractional.is_some();
        let slot = &mut self.slots[idx];
        slot.viewport.set_destination(logical.0 as i32, logical.1 as i32);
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
        logical: (u32, u32),
        scale_120: u32,
        qh: &QueueHandle<Self>,
    ) -> Result<wl_buffer::WlBuffer, String> {
        let paint = self.slots[idx].paint;
        let stride = bw * 4;
        let len = (stride as usize)
            .checked_mul(bh as usize)
            .ok_or("buffer allocation overflow")?;
        let mut pool = RawPool::new(len, &self.shm).map_err(|err| format!("shm pool: {err}"))?;
        {
            let mem = pool.mmap();
            match paint {
                Paint::Solid(color) => fill_argb(&mut mem[..len], color),
                Paint::Callui => paint_callui(&mut mem[..len], bw, bh, logical, scale_120),
                Paint::App(color) => paint_app(&mut mem[..len], bw, bh, scale_120, color),
            }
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

fn paint_app(buf: &mut [u8], bw: i32, bh: i32, scale_120: u32, color: u32) {
    fill_argb(buf, COLOR_BODY);
    let header = scale_px(56, scale_120).min(bh);
    let line_h = scale_px(2, scale_120).max(1);
    let pitch = scale_px(48, scale_120).max(1);
    let stride = bw as usize * 4;
    for y in 0..bh {
        let row_color = if y < header {
            Some(color)
        } else if (y - header) % pitch < line_h && y > header + pitch / 2 {
            Some(COLOR_LINE)
        } else {
            None
        };
        if let Some(c) = row_color {
            let row = &mut buf[y as usize * stride..(y as usize + 1) * stride];
            fill_argb(row, c);
        }
    }
}

fn paint_callui(buf: &mut [u8], bw: i32, bh: i32, logical: (u32, u32), scale_120: u32) {
    fill_argb(buf, 0);
    let (lw, lh) = logical;
    if lw <= 160 || lh <= 160 || bw <= 0 || bh <= 0 {
        return;
    }
    let x0 = scale_px(80, scale_120).clamp(0, bw) as usize;
    let y0 = scale_px(80, scale_120).clamp(0, bh) as usize;
    let x1 = scale_px(lw - 80, scale_120).clamp(0, bw) as usize;
    let y1 = scale_px(lh - 80, scale_120).clamp(0, bh) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let color = COLOR_CALL.to_ne_bytes();
    let stride = bw as usize;
    for y in y0..y1 {
        let row = y * stride;
        for x in x0..x1 {
            let i = (row + x) * 4;
            buf[i..i + 4].copy_from_slice(&color);
        }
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

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.output.is_none() {
            self.output = Some(output);
        }
        self.ensure_lock_surfaces(qh);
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
        if self.mode == Mode::Apps {
            // Стенд задач: закрывается одно окно, остальные живут.
            if let Some(idx) = self.slot_of_surface(window.wl_surface()) {
                self.slots.remove(idx);
            }
            return;
        }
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

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: SessionLock) {
        self.ensure_lock_surfaces(qh);
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.fail("session lock finished");
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let Some(idx) = self.slot_of_surface(surface.wl_surface()) else {
            return;
        };
        self.on_configure(idx, configure.new_size, qh);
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
delegate_session_lock!(App);

wayland_client::delegate_noop!(App: ignore WpViewporter);
wayland_client::delegate_noop!(App: ignore WpViewport);
wayland_client::delegate_noop!(App: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(App: ignore wl_buffer::WlBuffer);
