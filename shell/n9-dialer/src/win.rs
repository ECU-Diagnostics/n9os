//! Окно xdg (sctk 0.19): дробный масштаб, shm Abgr8888, кадр только по dirty + frame callback.

use crate::canvas::{Gfx, Ptr};
use n9_gfx::present::{self, GpuWin};
use n9_gfx::Canvas;
use std::time::Instant;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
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
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as fsm, wp_fractional_scale_v1 as fs},
    viewporter::client::{wp_viewport, wp_viewporter},
};

pub struct WindowOpts {
    pub app_id: &'static str,
    pub title: &'static str,
    pub fullscreen: bool,
    /// Окно входящего/разговора: первый кадр всегда через shm (мгновенно), GPU поднимается уже после него.
    pub gpu_late: bool,
}

pub struct Host {
    pub dirty: bool,
    pub quit: bool,
    /// Таймаут poll в мс. Никогда не вызывай poll с 0 (это busy-loop). Если пришло < 50, подними до 50.
    pub step_ms: i32,
}

pub trait UiApp {
    fn draw(&mut self, g: &mut Gfx);
    fn pointer(&mut self, host: &mut Host, p: Ptr, x: f32, y: f32);
    fn scroll(&mut self, host: &mut Host, dy: f32) {
        let _ = (host, dy);
    }
    fn tick(&mut self, host: &mut Host);
    /// Правая кнопка. То же меню, что долгое нажатие. Тело по умолчанию: App в main ещё не реализует.
    fn secondary(&mut self, host: &mut Host, x: f32, y: f32) {
        let _ = (host, x, y);
    }
    /// Левая кнопка или касание дольше 500 мс, один раз.
    fn hold(&mut self, host: &mut Host, x: f32, y: f32) {
        let _ = (host, x, y);
    }
    fn key_text(&mut self, host: &mut Host, text: &str) {
        let _ = (host, text);
    }
    fn key_sym(&mut self, host: &mut Host, sym: &str) {
        let _ = (host, sym);
    }
}

pub fn run(opts: &WindowOpts, host: &mut Host, app: &mut (dyn UiApp + 'static)) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("нет Wayland: {e}"))?;
    let (globals, mut eq) = registry_queue_init::<State>(&conn).map_err(|e| format!("wayland: {e}"))?;
    let qh = eq.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let xdg = XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();

    let surface = compositor.create_surface(&qh);
    let (fscale, viewport) = if let (Some(v), Some(m)) = (&viewporter, &fsmgr) {
        let f = m.get_fractional_scale(&surface, &qh, ());
        let vp = v.get_viewport(&surface, &qh, ());
        (Some(f), Some(vp))
    } else {
        (None, None)
    };

    let window = xdg.create_window(surface, WindowDecorations::None, &qh);
    window.set_app_id(opts.app_id);
    window.set_title(opts.title);
    if opts.fullscreen {
        window.set_fullscreen(None);
    } else {
        window.set_maximized();
    }
    window.commit();

    let scale = std::env::var("N9_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.75);
    // пул растёт по требованию (при GPU-режиме почти не используется)
    let pool = SlotPool::new(4096, &shm).map_err(|e| format!("shm: {e}"))?;
    let mut gfx = n9_gfx::Gfx::new()?;
    let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
    let want_gpu = present::gpu_wanted();
    let gpu = if want_gpu && !opts.gpu_late {
        match GpuWin::new(dpy, &mut gfx) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("n9-dialer: shm-fallback (GPU недоступен: {e})");
                None
            }
        }
    } else {
        if !want_gpu {
            eprintln!("n9-dialer: cpu (N9_GPU=0)");
        }
        None
    };
    // State у sctk 'static: host/app живут дольше цикла, доступ только отсюда.
    let mut st = State {
        registry: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output: OutputState::new(&globals, &qh),
        shm,
        window,
        qh,
        viewport,
        fscale,
        pool,
        gfx,
        gpu,
        gpu_pending: want_gpu && opts.gpu_late,
        gpu_since: None,
        dpy,
        painted: false,
        scale,
        int_scale: 1,
        lw: 393,
        lh: 816,
        configured: false,
        frame_pending: false,
        closed: false,
        px: 0.0,
        py: 0.0,
        ptr_down: false,
        touch_id: None,
        touch: None,
        pointer: None,
        keyboard: None,
        hold: None,
        host: host as *mut Host,
        app: app as *mut dyn UiApp,
    };

    loop {
        eq.flush().map_err(|e| format!("wayland: {e}"))?;
        eq.dispatch_pending(&mut st).map_err(|e| format!("wayland: {e}"))?;
        if st.closed || st.quit() {
            return Ok(());
        }
        st.fire_hold();
        if st.quit() {
            return Ok(());
        }
        st.paint();
        if st.quit() {
            return Ok(());
        }
        st.late_gpu();
        if st.gpu_watchdog() {
            continue;
        }

        let mut timeout = poll_timeout(st.step_ms());
        if let Some(t0) = st.gpu_since {
            let left = GPU_FRAME_WATCHDOG_MS.saturating_sub(t0.elapsed().as_millis() as u64).max(1);
            timeout = timeout.min(left as i32);
        }
        if let Some(left) = st.hold_wait_ms() {
            timeout = timeout.min(left);
        }
        if let Some(guard) = eq.prepare_read() {
            let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let r = unsafe { libc::poll(&mut pfd, 1, timeout) };
            if r < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("wayland: {err}"));
            }
            if r == 0 {
                drop(guard);
                st.fire_hold();
                st.tick();
                if st.quit() {
                    return Ok(());
                }
                continue;
            }
            if pfd.revents & libc::POLLIN != 0 {
                guard.read().map_err(|e| format!("wayland: {e}"))?;
            } else {
                drop(guard);
                if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return Err("wayland: соединение закрыто".into());
                }
            }
        }
    }
}

/// Сколько ждём frame callback после первого GPU-кадра; иначе считаем GPU-путь «немым» и рисуем через shm.
const GPU_FRAME_WATCHDOG_MS: u64 = 1500;

/// Физический размер текущего режима первого вывода (с учётом поворота).
fn output_px(state: &OutputState) -> Option<(i32, i32)> {
    let o = state.outputs().next()?;
    let i = state.info(&o)?;
    let m = i.modes.iter().find(|m| m.current)?;
    let (w, h) = m.dimensions;
    Some(if matches!(
        i.transform,
        wl_output::Transform::_90 | wl_output::Transform::_270 | wl_output::Transform::Flipped90 | wl_output::Transform::Flipped270
    ) {
        (h, w)
    } else {
        (w, h)
    })
}

fn poll_timeout(step_ms: i32) -> i32 {
    if step_ms < 0 {
        1000
    } else {
        step_ms.max(50)
    }
}

struct State {
    registry: RegistryState,
    seat_state: SeatState,
    output: OutputState,
    shm: Shm,
    window: Window,
    qh: QueueHandle<State>,
    viewport: Option<wp_viewport::WpViewport>,
    fscale: Option<fs::WpFractionalScaleV1>,
    pool: SlotPool,
    gfx: n9_gfx::Gfx,
    gpu: Option<GpuWin>,
    /// Поднять GPU после первого shm-кадра (окно вызова).
    gpu_pending: bool,
    /// Время GPU-кадра, на который ещё не пришёл frame callback.
    gpu_since: Option<Instant>,
    dpy: *mut std::ffi::c_void,
    painted: bool,
    scale: f64,
    int_scale: i32,
    lw: u32,
    lh: u32,
    configured: bool,
    frame_pending: bool,
    closed: bool,
    px: f32,
    py: f32,
    ptr_down: bool,
    touch_id: Option<i32>,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// Левая кнопка или касание, пока удержание ещё не сработало.
    hold: Option<Hold>,
    host: *mut Host,
    app: *mut dyn UiApp,
}

/// Долгое нажатие. Таймер — только уже существующий poll, без poll(0).
const HOLD_MS: u128 = 500;
const HOLD_SLOP: f32 = 8.0;

struct Hold {
    at: Instant,
    x: f32,
    y: f32,
    from_touch: bool,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.fscale.take() {
            f.destroy();
        }
    }
}

impl State {
    fn quit(&self) -> bool {
        unsafe { (*self.host).quit }
    }
    fn step_ms(&self) -> i32 {
        unsafe { (*self.host).step_ms }
    }
    fn tick(&mut self) {
        unsafe { (*self.app).tick(&mut *self.host) }
    }
    fn emit_ptr(&mut self, p: Ptr, x: f32, y: f32) {
        unsafe { (*self.app).pointer(&mut *self.host, p, x, y) }
    }
    fn emit_scroll(&mut self, dy: f32) {
        unsafe { (*self.app).scroll(&mut *self.host, dy) }
    }
    fn emit_secondary(&mut self, x: f32, y: f32) {
        unsafe { (*self.app).secondary(&mut *self.host, x, y) }
    }
    fn emit_hold(&mut self, x: f32, y: f32) {
        unsafe { (*self.app).hold(&mut *self.host, x, y) }
    }
    fn emit_key_text(&mut self, text: &str) {
        unsafe { (*self.app).key_text(&mut *self.host, text) }
    }
    fn emit_key_sym(&mut self, sym: &str) {
        unsafe { (*self.app).key_sym(&mut *self.host, sym) }
    }
    fn arm_hold(&mut self, x: f32, y: f32, from_touch: bool) {
        self.hold = Some(Hold { at: Instant::now(), x, y, from_touch });
    }
    fn clear_hold(&mut self, from_touch: bool) {
        if self.hold.as_ref().is_some_and(|h| h.from_touch == from_touch) {
            self.hold = None;
        }
    }
    /// Сдвиг больше 8 dp — прокрутка, не удержание.
    fn nudge_hold(&mut self, x: f32, y: f32, from_touch: bool) {
        let cancel = self.hold.as_ref().is_some_and(|h| {
            h.from_touch == from_touch && (h.x - x).abs().max((h.y - y).abs()) > HOLD_SLOP
        });
        if cancel {
            self.hold = None;
        }
    }
    fn fire_hold(&mut self) {
        let due = self.hold.as_ref().is_some_and(|h| h.at.elapsed().as_millis() >= HOLD_MS);
        if !due {
            return;
        }
        let Some(h) = self.hold.take() else { return };
        self.emit_hold(h.x, h.y);
    }
    /// Сколько ждать poll, чтобы поймать 500 мс. Никогда не 0.
    fn hold_wait_ms(&self) -> Option<i32> {
        let h = self.hold.as_ref()?;
        let elapsed = h.at.elapsed().as_millis();
        if elapsed >= HOLD_MS {
            Some(1)
        } else {
            Some((HOLD_MS - elapsed) as i32)
        }
    }
    fn mark_dirty(&mut self) {
        unsafe { (*self.host).dirty = true }
    }
    fn eff_scale(&self) -> f64 {
        if self.viewport.is_some() {
            self.scale
        } else {
            self.int_scale.max(1) as f64
        }
    }

    /// Первый кадр — сразу после configure. Дальше только если dirty и прошёл frame callback.
    fn paint(&mut self) {
        let dirty = unsafe { (*self.host).dirty };
        if !self.configured || self.frame_pending || !dirty {
            return;
        }
        let scale = self.eff_scale();
        let (pw, ph) = present::buffer_px(self.lw as f64, self.lh as f64, scale, output_px(&self.output));
        if pw == 0 || ph == 0 {
            return;
        }
        let app = self.app;
        if self.gpu.is_some() {
            // GPU: кадр пишется командами, коммит поверхности делает EGL внутри swap
            let surf = self.window.wl_surface().clone();
            let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
            let (viewport, int_scale, qh2) = (self.viewport.clone(), self.int_scale.max(1), self.qh.clone());
            let (dw, dh) = (self.lw as i32, self.lh as i32);
            let r = self.gpu.as_mut().unwrap().render(
                sp,
                pw,
                ph,
                scale as f32,
                &mut self.gfx,
                |c| unsafe { (*app).draw(&mut Gfx::new(c)) },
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
                    self.frame_pending = true;
                    self.painted = true;
                    self.gpu_since.get_or_insert_with(Instant::now);
                    unsafe { (*self.host).dirty = false }
                    return;
                }
                Err(e) => {
                    // тот же вызов paint сразу рисует shm ниже: окно не остаётся пустым
                    self.drop_gpu(&format!("кадр не удался: {e}"));
                }
            }
        }
        let stride = pw as i32 * 4;
        // KWin не объявляет Abgr8888: тогда Argb8888 + своп R/B перед attach
        let abgr = self.shm.formats().contains(&wl_shm::Format::Abgr8888);
        let fmt = if abgr { wl_shm::Format::Abgr8888 } else { wl_shm::Format::Argb8888 };
        let Ok((buffer, canvas)) = self.pool.create_buffer(pw as i32, ph as i32, stride, fmt) else {
            return;
        };
        {
            let mut c = Canvas::new(canvas, pw, ph, scale as f32, &mut self.gfx);
            unsafe { (*app).draw(&mut Gfx::new(&mut c)) }
        }
        if !abgr {
            n9_gfx::present::swap_rb(canvas);
        }
        let surf = self.window.wl_surface();
        if let Some(vp) = &self.viewport {
            surf.set_buffer_scale(1);
            vp.set_destination(self.lw as i32, self.lh as i32);
        } else {
            surf.set_buffer_scale(self.int_scale.max(1));
        }
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        if buffer.attach_to(surf).is_err() {
            return;
        }
        let qh = self.qh.clone();
        surf.frame(&qh, surf.clone());
        self.window.commit();
        self.frame_pending = true;
        self.painted = true;
        unsafe { (*self.host).dirty = false }
    }

    /// Отказ от GPU: освобождаем EGL-поверхность (до следующего shm-буфера на той же wl_surface) и контекст.
    fn drop_gpu(&mut self, why: &str) {
        if self.gpu.take().is_some() {
            eprintln!("n9-dialer: GPU отключён ({why}); рисуем через wl_shm");
        }
        self.gpu_pending = false;
        self.gpu_since = None;
    }

    /// Окно вызова: GPU поднимаем после первого показанного shm-кадра (его ничто не задерживает).
    fn late_gpu(&mut self) {
        if !self.gpu_pending || !self.painted || self.frame_pending {
            return;
        }
        self.gpu_pending = false;
        match GpuWin::new(self.dpy, &mut self.gfx) {
            Ok(g) => {
                self.gpu = Some(g);
                self.mark_dirty();
            }
            Err(e) => eprintln!("n9-dialer: остаёмся на shm (GPU недоступен: {e})"),
        }
    }

    /// GPU-кадр показан, а frame callback не приходит дольше срока: откат на shm. true -- откатились.
    fn gpu_watchdog(&mut self) -> bool {
        match self.gpu_since {
            Some(t0) if self.gpu.is_some() && t0.elapsed().as_millis() as u64 > GPU_FRAME_WATCHDOG_MS => {
                self.drop_gpu("нет frame callback после GPU-кадра");
                self.frame_pending = false;
                self.mark_dirty();
                true
            }
            _ => false,
        }
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        self.int_scale = f.max(1);
        if self.viewport.is_none() {
            self.mark_dirty();
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if surface == self.window.wl_surface() {
            self.frame_pending = false;
            self.gpu_since = None;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for State {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.closed = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        if let (Some(w), Some(h)) = c.new_size {
            let (w, h) = (w.get(), h.get());
            if w > 0 {
                self.lw = w;
            }
            if h > 0 {
                self.lh = h;
            }
        }
        self.configured = true;
        self.frame_pending = false;
        self.mark_dirty();
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch && self.touch.is_none() {
            self.touch = self.seat_state.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seat_state.get_keyboard(qh, &seat, None).ok();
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

impl TouchHandler for State {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: wl_surface::WlSurface, id: i32, pos: (f64, f64)) {
        if self.touch_id.is_some() {
            return;
        }
        self.touch_id = Some(id);
        let (x, y) = (pos.0 as f32, pos.1 as f32);
        self.px = x;
        self.py = y;
        self.arm_hold(x, y, true);
        self.emit_ptr(Ptr::Down, x, y);
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if self.touch_id != Some(id) {
            return;
        }
        self.touch_id = None;
        self.clear_hold(true);
        self.emit_ptr(Ptr::Up, self.px, self.py);
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, pos: (f64, f64)) {
        if self.touch_id != Some(id) {
            return;
        }
        let (x, y) = (pos.0 as f32, pos.1 as f32);
        self.px = x;
        self.py = y;
        self.nudge_hold(x, y, true);
        self.emit_ptr(Ptr::Move, x, y);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.touch_id = None;
        self.clear_hold(true);
    }
}

impl PointerHandler for State {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            if &e.surface != self.window.wl_surface() {
                continue;
            }
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Press { button, .. } => {
                    self.px = x;
                    self.py = y;
                    // 0x111 — правая кнопка: не Ptr::Down, то же меню, что долгое нажатие.
                    if button == BTN_RIGHT {
                        self.emit_secondary(x, y);
                    } else {
                        self.ptr_down = true;
                        self.arm_hold(x, y, false);
                        self.emit_ptr(Ptr::Down, x, y);
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if button != BTN_RIGHT && self.ptr_down {
                        self.ptr_down = false;
                        self.clear_hold(false);
                        self.emit_ptr(Ptr::Up, x, y);
                    }
                }
                PointerEventKind::Motion { .. } if self.ptr_down => {
                    self.px = x;
                    self.py = y;
                    self.nudge_hold(x, y, false);
                    self.emit_ptr(Ptr::Move, x, y);
                }
                PointerEventKind::Axis { vertical, .. } => {
                    if vertical.absolute != 0.0 {
                        self.emit_scroll(vertical.absolute as f32);
                    }
                }
                _ => {}
            }
        }
    }
}

impl KeyboardHandler for State {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        if event.keysym == Keysym::BackSpace {
            self.emit_key_sym("BackSpace");
            return;
        }
        if event.keysym == Keysym::Return {
            self.emit_key_sym("Return");
            return;
        }
        if event.keysym == Keysym::KP_Enter {
            self.emit_key_sym("KP_Enter");
            return;
        }
        if event.keysym == Keysym::Escape {
            self.emit_key_sym("Escape");
            return;
        }
        if let Some(s) = event.utf8.as_deref() {
            if !s.is_empty() && !s.chars().all(|c| c.is_control()) {
                self.emit_key_text(s);
            }
        }
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: Modifiers,
        _: u32,
    ) {
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_viewporter::WpViewporter, ()> for State {
    fn event(_: &mut Self, _: &wp_viewporter::WpViewporter, _: wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_viewport::WpViewport, ()> for State {
    fn event(_: &mut Self, _: &wp_viewport::WpViewport, _: wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fsm::WpFractionalScaleManagerV1, ()> for State {
    fn event(_: &mut Self, _: &fsm::WpFractionalScaleManagerV1, _: fsm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fs::WpFractionalScaleV1, ()> for State {
    fn event(st: &mut Self, _: &fs::WpFractionalScaleV1, e: fs::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let fs::Event::PreferredScale { scale } = e {
            st.scale = scale as f64 / 120.0;
            st.mark_dirty();
        }
    }
}

delegate_compositor!(State);
delegate_output!(State);
delegate_shm!(State);
delegate_seat!(State);
delegate_touch!(State);
delegate_pointer!(State);
delegate_keyboard!(State);
delegate_xdg_shell!(State);
delegate_xdg_window!(State);
delegate_registry!(State);
