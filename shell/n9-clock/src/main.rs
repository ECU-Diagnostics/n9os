// n9-clock: «Часы» для N9OS — будильник, часы, таймер, секундомер.
//   n9-clock                GUI (xdg-окно, app_id n9-clock)
//   n9-clock --daemon       демон срабатывания (user-служба)
//   n9-clock --ring alarm:ID|timer   полноэкранный звонок (app_id n9-alarm), запускается демоном
//   N9_DUMP=кадр.png N9_VIEW=alarms|alarms-open|edit|edit-min|clock|timer|timer-run|stopwatch|stopwatch-run|ring|ring-timer
mod daemon;
mod model;
mod wake;
mod wakeclient;
mod ui;
mod vibe;

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym},
        pointer::{PointerEvent, PointerEventKind, PointerHandler, BTN_RIGHT},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    shell::{
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use n9_gfx::{present, Canvas, Gfx};
use ui::{Ring, RingSrc, Ui};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as fsm, wp_fractional_scale_v1 as fs},
    viewporter::client::{wp_viewport, wp_viewporter},
};

/// Корень файловой системы (для тестов на ПК: N9_ROOT).
pub fn root() -> String {
    std::env::var("N9_ROOT").unwrap_or_default()
}

pub const DEFAULT_SOUND: &str = "/usr/share/sounds/freedesktop/stereo/alarm-clock-elapsed.oga";

/// pw-play с заданной громкостью; ребёнок умирает вместе с родителем.
pub fn spawn_play(path: &str, vol: f32) -> Option<std::process::Child> {
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new("pw-play");
    c.arg(format!("--volume={vol:.2}")).arg(path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    c.spawn().ok()
}

/// Нарастающий звук: громкость 0.15 → 1.0 за 30 с, мелодия повторяется.
fn start_ring_sound(path: String, stop: Arc<AtomicBool>, pid: Arc<AtomicI32>) {
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let vol = (0.15 + t0.elapsed().as_secs_f32() / 30.0 * 0.85).min(1.0);
            let p = if std::path::Path::new(&path).exists() { path.clone() } else { DEFAULT_SOUND.to_string() };
            let Some(mut ch) = spawn_play(&p, vol) else {
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            };
            pid.store(ch.id() as i32, Ordering::Relaxed);
            loop {
                if stop.load(Ordering::Relaxed) {
                    let _ = ch.kill();
                    let _ = ch.wait();
                    return;
                }
                if let Ok(Some(_)) = ch.try_wait() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
    });
}

struct App {
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    shm: Shm,
    window: Window,
    viewport: Option<wp_viewport::WpViewport>,
    pool: SlotPool,
    gfx: Gfx,
    gpu: Option<present::GpuWin>,
    qh: QueueHandle<App>,
    scale: f64,
    int_scale: i32,
    lw: u32,
    lh: u32,
    configured: bool,
    dirty: bool,
    pending_frame: bool,
    ui: Ui,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
}

impl App {
    fn eff_scale(&self) -> f64 {
        if self.viewport.is_some() {
            self.scale
        } else {
            self.int_scale as f64
        }
    }
    fn set_scale(&self, surf: &wl_surface::WlSurface) {
        if let Some(vp) = &self.viewport {
            surf.set_buffer_scale(1);
            vp.set_destination(self.lw as i32, self.lh as i32);
        } else {
            surf.set_buffer_scale(self.int_scale);
        }
    }
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let s = self.eff_scale();
        let (pw, ph) = buffer_px(self.lw as f64, self.lh as f64, s, output_px(&self.output));
        if pw == 0 || ph == 0 {
            return;
        }
        let (lw, lh) = (self.lw as f32, self.lh as f32);
        if self.gpu.is_some() {
            // GPU: кадр рисуется командами, коммит поверхности делает EGL внутри swap
            let surf = self.window.wl_surface().clone();
            let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
            let (viewport, int_scale, qh2) = (self.viewport.clone(), self.int_scale, self.qh.clone());
            let (dw, dh) = (self.lw as i32, self.lh as i32);
            let ui = &mut self.ui;
            let r = self.gpu.as_mut().unwrap().render(
                sp,
                pw,
                ph,
                s as f32,
                &mut self.gfx,
                |c| ui.draw(c, lw, lh),
                || {
                    if let Some(vp) = &viewport {
                        surf.set_buffer_scale(1);
                        vp.set_destination(dw, dh);
                    } else {
                        surf.set_buffer_scale(int_scale);
                    }
                    surf.frame(&qh2, surf.clone());
                },
            );
            match r {
                Ok(()) => {
                    self.dirty = false;
                    self.pending_frame = true;
                    return;
                }
                Err(e) => {
                    eprintln!("n9-clock: GPU-кадр не удался ({e}); переходим на wl_shm");
                    self.gpu = None;
                    self.dirty = true;
                    return;
                }
            }
        }
        // KWin не объявляет Abgr8888: тогда Argb8888 + своп R/B перед attach
        let abgr = self.shm.formats().contains(&wl_shm::Format::Abgr8888);
        let fmt = if abgr { wl_shm::Format::Abgr8888 } else { wl_shm::Format::Argb8888 };
        let Ok((buffer, canvas)) = self.pool.create_buffer(pw as i32, ph as i32, pw as i32 * 4, fmt) else {
            return;
        };
        {
            let mut c = Canvas::new(canvas, pw, ph, s as f32, &mut self.gfx);
            self.ui.draw(&mut c, lw, lh);
        }
        if !abgr {
            n9_gfx::present::swap_rb(canvas);
        }
        let surf = self.window.wl_surface();
        self.set_scale(surf);
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        surf.frame(qh, surf.clone());
        let _ = buffer.attach_to(surf);
        self.window.commit();
        self.dirty = false;
        self.pending_frame = true;
    }

    /// wl_keyboard только пока поле имени просит клавиатуру.
    fn sync_keyboard(&mut self) {
        if self.ui.wants_keyboard() {
            if self.keyboard.is_none() {
                let qh = self.qh.clone();
                let seats: Vec<_> = self.seat.seats().collect();
                for seat in &seats {
                    if let Ok(kb) = self.seat.get_keyboard(&qh, seat, None) {
                        self.keyboard = Some(kb);
                        break;
                    }
                }
            }
        } else if let Some(kb) = self.keyboard.take() {
            kb.release();
        }
    }
}

fn demo_view(ui: &mut Ui, v: &str) {
    ui.demo();
    match v {
        "alarms-open" => ui.expanded = Some(0),
        "edit" => ui.test_edit(false),
        "edit-min" => ui.test_edit(true),
        "clock" => ui.tab = ui::Tab::Clock,
        "timer" => ui.tab = ui::Tab::Timer,
        "timer-run" => ui.test_timer_run(),
        "stopwatch" => ui.tab = ui::Tab::Stopwatch,
        "stopwatch-run" => ui.test_sw_run(),
        "ring" => ui.ring = Some(Ring { src: RingSrc::Alarm(1), label: "Работа".into(), snooze_min: 10 }),
        "ring-timer" => ui.ring = Some(Ring { src: RingSrc::Timer, label: String::new(), snooze_min: 1 }),
        _ => {}
    }
}

fn dump(path: &str) {
    let (pw, ph, s, lw, lh) = n9_gfx::panel::dump_geometry();
    let mut ui = Ui::new(false);
    demo_view(&mut ui, &std::env::var("N9_VIEW").unwrap_or_else(|_| "alarms".into()));
    let mut gfx = Gfx::new().expect("шрифты");
    let mut buf = vec![0u8; (pw * ph * 4) as usize];
    // GPU только по явному N9_GPU=1 (на ПК: программный Mesa)
    let mut done = false;
    if present::gpu_explicit() {
        match present::GpuOff::new(pw, ph, &mut gfx) {
            Ok(mut g) => {
                eprintln!("n9-clock dump: gpu ({})", g.renderer());
                match g.frame(pw, ph, s, &mut gfx, |c| ui.draw(c, lw as f32, lh as f32), &mut buf) {
                    Ok(()) => done = true,
                    Err(e) => eprintln!("n9-clock dump: GPU-кадр не удался ({e}), CPU"),
                }
            }
            Err(e) => eprintln!("n9-clock dump: GPU недоступен ({e}), CPU"),
        }
    }
    if !done {
        eprintln!("n9-clock dump: cpu");
        let mut c = Canvas::new(&mut buf, pw, ph, s, &mut gfx);
        ui.draw(&mut c, lw as f32, lh as f32);
    }
    let pm = tiny_skia::Pixmap::from_vec(buf, tiny_skia::IntSize::from_wh(pw, ph).unwrap()).unwrap();
    pm.save_png(path).expect("png");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--daemon") {
        return daemon::run();
    }
    if let Ok(p) = std::env::var("N9_DUMP") {
        return dump(&p);
    }
    let ring_arg = if args.get(1).map(String::as_str) == Some("--ring") { args.get(2).cloned() } else { None };

    let mut ui = Ui::new(true);
    let stop = Arc::new(AtomicBool::new(false));
    let pid = Arc::new(AtomicI32::new(0));
    if let Some(r) = &ring_arg {
        let a = model::load_alarms();
        let (src, label, snooze, sound, vib) = if let Some(id) = r.strip_prefix("alarm:").and_then(|i| i.parse::<u32>().ok()) {
            let al = a.iter().find(|x| x.id == id);
            (
                RingSrc::Alarm(id),
                al.map(|x| x.label.clone()).unwrap_or_default(),
                al.map(|x| x.snooze_min).unwrap_or(10),
                al.map(|x| x.sound.clone()).unwrap_or_default(),
                al.is_none_or(|x| x.vibrate),
            )
        } else {
            (RingSrc::Timer, String::new(), 1, String::new(), true)
        };
        ui.ring = Some(Ring { src, label, snooze_min: snooze });
        let path = if sound.is_empty() { DEFAULT_SOUND.to_string() } else { sound };
        start_ring_sound(path, stop.clone(), pid.clone());
        if vib {
            vibe::ring(stop.clone());
        }
    }
    let is_ring = ring_arg.is_some();
    if is_ring {
        wakeclient::ring_started();
    }
    let started = std::time::Instant::now();

    let conn = Connection::connect_to_env().expect("нет Wayland");
    let (globals, mut eq) = registry_queue_init::<App>(&conn).expect("реестр");
    let qh = eq.handle();
    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor");
    let xdg = XdgShell::bind(&globals, &qh).expect("xdg_shell");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm");
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let surface = compositor.create_surface(&qh);
    let viewport = match (&viewporter, &fsmgr) {
        (Some(v), Some(m)) => {
            m.get_fractional_scale(&surface, &qh, ());
            Some(v.get_viewport(&surface, &qh, ()))
        }
        _ => None,
    };
    let window = xdg.create_window(surface, WindowDecorations::None, &qh);
    if is_ring {
        window.set_title("Будильник");
        window.set_app_id("n9-alarm");
        window.set_fullscreen(None);
    } else {
        window.set_title("Часы");
        window.set_app_id("n9-clock");
        window.set_maximized();
    }
    window.commit();
    let env_scale = std::env::var("N9_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.75);
    // shm-пул растёт по требованию (нужен только при откате с GPU)
    let pool = SlotPool::new(4096, &shm).expect("пул shm");
    let mut gfx = Gfx::new().expect("шрифты n9-gfx");
    let gpu = if present::gpu_wanted() {
        let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
        match present::GpuWin::new(dpy, &mut gfx) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("n9-clock: shm-fallback (GPU недоступен: {e})");
                None
            }
        }
    } else {
        eprintln!("n9-clock: cpu (N9_GPU=0)");
        None
    };
    let mut app = App {
        registry: RegistryState::new(&globals),
        seat: SeatState::new(&globals, &qh),
        output: OutputState::new(&globals, &qh),
        shm,
        window,
        viewport,
        pool,
        gfx,
        gpu,
        qh: qh.clone(),
        scale: env_scale,
        int_scale: 1,
        lw: 393,
        lh: 816,
        configured: false,
        dirty: true,
        pending_frame: false,
        ui,
        touch: None,
        pointer: None,
        keyboard: None,
    };

    loop {
        let _ = eq.flush();
        if eq.dispatch_pending(&mut app).is_err() {
            break;
        }
        if app.ui.quit || (is_ring && started.elapsed().as_secs() > 600) {
            break;
        }
        // Таймаут: пока кадр не подтверждён (окно скрыто) — спим до событий, не перерисовываем.
        let timeout = if app.pending_frame { -1 } else { app.ui.timeout_ms() };
        if let Some(guard) = eq.prepare_read() {
            let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let r = unsafe { libc::poll(&mut pfd, 1, timeout) };
            if r > 0 {
                if guard.read().is_err() {
                    break;
                }
            } else {
                drop(guard);
            }
        }
        if eq.dispatch_pending(&mut app).is_err() {
            break;
        }
        if app.ui.tick() {
            app.dirty = true;
        }
        if app.configured && app.dirty && !app.pending_frame {
            app.draw(&qh);
        }
        app.sync_keyboard();
    }
    stop.store(true, Ordering::Relaxed);
    let p = pid.load(Ordering::Relaxed);
    if p > 0 {
        unsafe { libc::kill(p, libc::SIGKILL) };
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        self.int_scale = f.max(1);
        if self.viewport.is_none() {
            self.dirty = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.pending_frame = false;
        if self.ui.tick() {
            self.dirty = true;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.ui.quit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        if let (Some(w), Some(h)) = c.new_size {
            self.lw = w.get();
            self.lh = h.get();
        }
        self.configured = true;
        self.pending_frame = false;
        self.dirty = true;
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch && self.touch.is_none() {
            self.touch = self.seat.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat.get_pointer(qh, &seat).ok();
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() && self.ui.wants_keyboard() {
            self.keyboard = self.seat.get_keyboard(qh, &seat, None).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch {
            if let Some(t) = self.touch.take() {
                t.release();
            }
        }
        if cap == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl TouchHandler for App {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: wl_surface::WlSurface, id: i32, pos: (f64, f64)) {
        if id == 0 && self.ui.down(pos.0 as f32, pos.1 as f32) {
            self.dirty = true;
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if id == 0 && self.ui.up() {
            self.dirty = true;
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, pos: (f64, f64)) {
        if id == 0 && self.ui.motion(pos.0 as f32, pos.1 as f32) {
            self.dirty = true;
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.ui.cancel();
        self.dirty = true;
    }
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            let ch = match e.kind {
                PointerEventKind::Press { button, .. } if button == BTN_RIGHT => self.ui.right_tap(x, y),
                PointerEventKind::Press { .. } => self.ui.down(x, y),
                PointerEventKind::Release { button, .. } if button == BTN_RIGHT => false,
                PointerEventKind::Release { .. } => self.ui.up(),
                PointerEventKind::Motion { .. } => self.ui.motion(x, y),
                PointerEventKind::Axis { vertical, .. } => {
                    let dy = if vertical.absolute.abs() > 0.1 {
                        vertical.absolute as f32
                    } else {
                        vertical.discrete as f32 * 48.0
                    };
                    self.ui.scroll_list(dy)
                }
                _ => false,
            };
            if ch {
                self.dirty = true;
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}
impl Dispatch<wp_viewporter::WpViewporter, ()> for App {
    fn event(_: &mut Self, _: &wp_viewporter::WpViewporter, _: wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_viewport::WpViewport, ()> for App {
    fn event(_: &mut Self, _: &wp_viewport::WpViewport, _: wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fsm::WpFractionalScaleManagerV1, ()> for App {
    fn event(_: &mut Self, _: &fsm::WpFractionalScaleManagerV1, _: fsm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fs::WpFractionalScaleV1, ()> for App {
    fn event(app: &mut Self, _: &fs::WpFractionalScaleV1, e: fs::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let fs::Event::PreferredScale { scale } = e {
            app.scale = scale as f64 / 120.0;
            app.dirty = true;
        }
    }
}
impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        if !self.ui.wants_keyboard() {
            return;
        }
        let ch = if event.keysym == Keysym::Return || event.keysym == Keysym::KP_Enter {
            self.ui.type_enter()
        } else if event.keysym == Keysym::BackSpace {
            self.ui.type_backspace()
        } else if let Some(s) = event.utf8.as_deref() {
            let mut any = false;
            for c in s.chars() {
                if !c.is_control() {
                    any |= self.ui.type_char(c);
                }
            }
            any
        } else {
            false
        };
        if ch {
            self.dirty = true;
        }
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: smithay_client_toolkit::seat::keyboard::Modifiers, _: u32) {}
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_touch!(App);
delegate_pointer!(App);
delegate_keyboard!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);

use present::buffer_px;

/// Физический размер текущего режима первого вывода (с учётом поворота).
fn output_px(state: &OutputState) -> Option<(i32, i32)> {
    use wayland_client::protocol::wl_output::Transform as T;
    let o = state.outputs().next()?;
    let i = state.info(&o)?;
    let m = i.modes.iter().find(|m| m.current)?;
    let (w, h) = m.dimensions;
    Some(if matches!(i.transform, T::_90 | T::_270 | T::Flipped90 | T::Flipped270) { (h, w) } else { (w, h) })
}

#[cfg(test)]
mod size_tests {
    use super::buffer_px;
    #[test]
    fn snaps_to_output() {
        assert_eq!(buffer_px(393.0, 816.0, 2.75, None), (1081, 2244));
        assert_eq!(buffer_px(393.0, 816.0, 2.75, Some((1080, 2244))), (1080, 2244));
        assert_eq!(buffer_px(300.0, 400.0, 2.75, Some((1080, 2244))), (825, 1100));
    }
}
