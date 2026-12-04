//! Wayland-бэкенд: xdg-окно, дробный масштаб, shm Abgr8888 (рисуем прямо в буфер), касания/указатель/клавиатура,
//! zwp_text_input_v3, цикл на poll.

use crate::app::{now_ms, App, Config, Ctx};
use crate::canvas::{Canvas, Gfx};
use crate::event::Event;
use crate::gesture::Gesture;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_shm,
    delegate_touch, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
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
    text_input::zv3::client::{zwp_text_input_manager_v3 as tim, zwp_text_input_v3 as ti},
    viewporter::client::{wp_viewport, wp_viewporter},
};

const REPEAT_DELAY: u64 = 400;
const REPEAT_RATE: u64 = 35;

struct Backend {
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    shm: Shm,
    window: Window,
    qh: QueueHandle<Backend>,
    viewport: Option<wp_viewport::WpViewport>,
    pool: SlotPool,
    scale: f64,
    int_scale: i32,
    lw: u32,
    lh: u32,
    configured: bool,
    frame_pending: bool,
    /// Прошлый кадр упёрся в «текстур ещё нет»: не крутить poll с таймаутом 0.
    tex_backoff: bool,
    app: Box<dyn App>,
    ctx: Ctx,
    gfx: Gfx,
    gpu: Option<crate::present::GpuWin>,
    /// Damage прошлого shm-кадра (без шлейфа): чтобы закрытый виджет попал в damage_buffer.
    last_damage: Vec<n9_gpu::RectPx>,
    gesture: Gesture,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    touch_id: Option<i32>,
    ti_mgr: Option<tim::ZwpTextInputManagerV3>,
    ti: Option<ti::ZwpTextInputV3>,
    ti_entered: bool,
    ti_pending: TiPending,
    repeat: Option<(u32, Option<String>, u64)>,
    exit: bool,
}

#[derive(Default)]
struct TiPending {
    commit: Option<String>,
    preedit: Option<String>,
    del: Option<(u32, u32)>,
}

impl Backend {
    fn eff_scale(&self) -> f64 {
        if self.viewport.is_some() {
            self.scale
        } else {
            self.int_scale as f64
        }
    }

    fn deliver(&mut self, e: Event) {
        self.ctx.now = now_ms();
        if self.app.event(e, &mut self.ctx) {
            self.ctx.dirty = true;
        }
    }

    fn deliver_all(&mut self, evs: Vec<Event>) {
        for e in evs {
            self.deliver(e);
        }
    }

    fn resized(&mut self) {
        let s = self.eff_scale() as f32;
        self.ctx.w = self.lw as f32;
        self.ctx.h = self.lh as f32;
        self.ctx.scale = s;
        let e = Event::Resize { w: self.lw as f32, h: self.lh as f32, scale: s };
        self.deliver(e);
        self.ctx.dirty = true;
    }

    fn draw(&mut self) {
        let s = self.eff_scale();
        let (pw, ph) = buffer_px(self.lw as f64, self.lh as f64, s, output_px(&self.output));
        if pw == 0 || ph == 0 {
            return;
        }
        if self.gpu.is_some() {
            self.ctx.now = now_ms();
            self.ctx.dirty = false;
            self.ctx.anim = false;
            let surf = self.window.wl_surface().clone();
            let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
            let (lw, lh, qh, viewport, int_scale) = (self.lw, self.lh, self.qh.clone(), self.viewport.clone(), self.int_scale);
            let (app, ctx) = (&mut self.app, &mut self.ctx);
            let r = self.gpu.as_mut().unwrap().render(
                sp,
                pw,
                ph,
                s as f32,
                &mut self.gfx,
                |c| app.draw(c, ctx),
                || {
                    if let Some(vp) = &viewport {
                        surf.set_buffer_scale(1);
                        vp.set_destination(lw as i32, lh as i32);
                    } else {
                        surf.set_buffer_scale(int_scale);
                    }
                    surf.frame(&qh, surf.clone());
                },
            );
            match r {
                Ok(()) => {
                    // pre_swap (и frame callback) был только если swap реально случился.
                    // Пустой кадр возвращает Ok без колбэка — не ставим frame_pending, иначе клиент встанет.
                    if self.gpu.as_ref().map(|g| g.presented()).unwrap_or(false) {
                        self.frame_pending = true;
                    }
                    return;
                }
                Err(e) if e == "textures-not-ready" => {
                    // Атлас ещё не готов: это не смерть GPU, поверхность не трогаем, кадр повторим.
                    self.ctx.dirty = true;
                    self.tex_backoff = true;
                    return;
                }
                Err(e) => {
                    eprintln!("n9-gfx: GPU-кадр не удался ({e}); переходим на wl_shm");
                    self.gpu = None;
                    // первый shm-кадр закрасит весь буфер: на экране ещё содержимое GPU
                    self.last_damage = vec![n9_gpu::RectPx::new(0, 0, pw as i32, ph as i32)];
                    self.ctx.dirty = true;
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
        self.ctx.now = now_ms();
        self.ctx.dirty = false;
        self.ctx.anim = false;
        let drawn = {
            let mut c = Canvas::new(canvas, pw, ph, s as f32, &mut self.gfx);
            self.app.draw(&mut c, &mut self.ctx);
            c.take_damage()
        };
        // Пусто — ничего не менялось: не attach и не commit (и не frame: его заберёт следующий commit).
        if drawn.is_empty() {
            return;
        }
        if !abgr {
            crate::present::swap_rb(canvas);
        }
        let mut present_dmg = drawn.clone();
        present_dmg.extend(self.last_damage.iter().copied());
        let present_dmg = n9_gpu::present::coalesce_rects(&present_dmg, pw, ph);
        // в историю — только нарисованное сейчас, не объединение со шлейфом (иначе область только растёт)
        self.last_damage = drawn;
        let surf = self.window.wl_surface();
        if let Some(vp) = &self.viewport {
            surf.set_buffer_scale(1);
            vp.set_destination(self.lw as i32, self.lh as i32);
        } else {
            surf.set_buffer_scale(self.int_scale);
        }
        // y вниз, как у полного буфера: damage_buffer, не EGL (там Y перевёрнут).
        for r in &present_dmg {
            if r.w > 0 && r.h > 0 {
                surf.damage_buffer(r.x, r.y, r.w, r.h);
            }
        }
        surf.frame(&self.qh, surf.clone());
        self.frame_pending = true;
        let _ = buffer.attach_to(surf);
        self.window.commit();
    }

    /// Применить то, что приложение просило через ctx (клавиатура, заголовок).
    fn apply_requests(&mut self) {
        if let Some(t) = self.ctx.title.take() {
            self.window.set_title(t);
        }
        if let Some(want) = self.ctx.text_want.take() {
            self.ctx.text_state = want;
            self.sync_text_input();
        }
        if self.ctx.cursor_rect.is_some() && self.ctx.text_state {
            self.sync_text_input();
        }
        if self.ctx.quit {
            self.exit = true;
        }
    }

    fn sync_text_input(&mut self) {
        let Some(t) = &self.ti else { return };
        if !self.ti_entered {
            return;
        }
        if self.ctx.text_state {
            t.enable();
            t.set_content_type(ti::ContentHint::None, ti::ContentPurpose::Normal);
            if let Some((x, y, w, h)) = self.ctx.cursor_rect.take() {
                t.set_cursor_rectangle(x, y, w.max(1), h.max(1));
            }
        } else {
            t.disable();
        }
        t.commit();
    }

    fn pointer_down(&mut self, x: f32, y: f32, t: u32) {
        let mut out = Vec::new();
        self.gesture.down(x, y, t as u64, now_ms(), &mut out);
        self.deliver_all(out);
    }
    fn pointer_move(&mut self, x: f32, y: f32, t: u32) {
        let mut out = Vec::new();
        self.gesture.motion(x, y, t as u64, &mut out);
        self.deliver_all(out);
    }
    fn pointer_up(&mut self, x: f32, y: f32, t: u32) {
        let mut out = Vec::new();
        self.gesture.up(x, y, t as u64, &mut out);
        self.deliver_all(out);
    }
    fn pointer_cancel(&mut self) {
        let mut out = Vec::new();
        self.gesture.cancel(&mut out);
        self.deliver_all(out);
    }
}

pub fn run(app: Box<dyn App>, cfg: Config) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("нет Wayland: {e}"))?;
    let (globals, mut eq) = registry_queue_init::<Backend>(&conn).map_err(|e| e.to_string())?;
    let qh = eq.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let xdg = XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let ti_mgr: Option<tim::ZwpTextInputManagerV3> = globals.bind(&qh, 1..=1, ()).ok();

    let surface = compositor.create_surface(&qh);
    let viewport = match (&viewporter, &fsmgr) {
        (Some(v), Some(m)) => {
            m.get_fractional_scale(&surface, &qh, ());
            Some(v.get_viewport(&surface, &qh, ()))
        }
        _ => None,
    };
    let window = xdg.create_window(surface, WindowDecorations::None, &qh);
    window.set_title(cfg.title.clone());
    window.set_app_id(cfg.app_id.clone());
    if cfg.fullscreen {
        window.set_fullscreen(None);
    } else if cfg.maximized {
        window.set_maximized();
    }
    window.commit();

    let scale = std::env::var("N9_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.75);
    let (lw, lh) = cfg.size.unwrap_or(crate::panel::logical_int(crate::panel::PANEL_W, crate::panel::PANEL_H, crate::panel::SCALE));
    let pool = SlotPool::new(4096, &shm).map_err(|e| e.to_string())?;
    let mut gfx = Gfx::new()?;
    let gpu = if crate::present::gpu_wanted() {
        let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
        match crate::present::GpuWin::new(dpy, &mut gfx) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("n9-gfx backend: shm-fallback (GPU недоступен: {e})");
                None
            }
        }
    } else {
        eprintln!("n9-gfx backend: cpu (N9_GPU=0)");
        None
    };
    let mut b = Backend {
        registry: RegistryState::new(&globals),
        seat: SeatState::new(&globals, &qh),
        output: OutputState::new(&globals, &qh),
        shm,
        window,
        qh: qh.clone(),
        viewport,
        pool,
        scale,
        int_scale: 1,
        lw,
        lh,
        configured: false,
        frame_pending: false,
        tex_backoff: false,
        app,
        ctx: Ctx::new(lw as f32, lh as f32, scale as f32),
        gfx,
        gpu,
        last_damage: Vec::new(),
        gesture: Gesture::new(),
        touch: None,
        pointer: None,
        keyboard: None,
        touch_id: None,
        ti_mgr,
        ti: None,
        ti_entered: false,
        ti_pending: TiPending::default(),
        repeat: None,
        exit: false,
    };
    b.app.init(&mut b.ctx);
    b.apply_requests();
    let waker = b.ctx.waker();

    while !b.exit {
        let _ = eq.flush();
        if eq.dispatch_pending(&mut b).is_err() {
            break;
        }
        b.apply_requests();

        // сколько ждать
        let now = now_ms();
        let can_draw = b.configured && !b.frame_pending;
        let mut deadline: Option<u64> = None;
        let mut upd = |d: u64| deadline = Some(deadline.map_or(d, |x: u64| x.min(d)));
        for t in &b.ctx.timers {
            upd(t.0);
        }
        if let Some(d) = b.gesture.deadline() {
            upd(d);
        }
        if let Some(r) = &b.repeat {
            upd(r.2);
        }
        let timeout: i32 = if b.tex_backoff {
            b.tex_backoff = false;
            16
        } else if can_draw && (b.ctx.dirty || b.ctx.anim) {
            0
        } else {
            deadline.map_or(-1, |d| d.saturating_sub(now).min(i32::MAX as u64) as i32)
        };

        let guard = eq.prepare_read();
        let mut pfds = vec![
            libc::pollfd { fd: conn.as_fd_raw(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: waker.fd(), events: libc::POLLIN, revents: 0 },
        ];
        for (fd, _) in &b.ctx.fds {
            pfds.push(libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 });
        }
        let fds_ids: Vec<u32> = b.ctx.fds.iter().map(|f| f.1).collect();
        // если события уже лежат в очереди (guard=None), не спим
        let tmo = if guard.is_none() { 0 } else { timeout };
        let r = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, tmo) };
        if let Some(g) = guard {
            if r > 0 && pfds[0].revents & libc::POLLIN != 0 {
                if g.read().is_err() {
                    break;
                }
            } else {
                drop(g);
            }
        }
        if eq.dispatch_pending(&mut b).is_err() {
            break;
        }
        if r > 0 {
            if pfds[1].revents & libc::POLLIN != 0 {
                waker.drain();
                b.deliver(Event::Wake);
            }
            for (i, id) in fds_ids.iter().enumerate() {
                if pfds[2 + i].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    b.deliver(Event::Fd(*id));
                }
            }
        }
        // таймеры, долгое нажатие, повтор клавиш
        let now = now_ms();
        b.ctx.now = now;
        let due: Vec<u32> = b.ctx.timers.iter().filter(|t| t.0 <= now).map(|t| t.1).collect();
        b.ctx.timers.retain(|t| t.0 > now);
        for id in due {
            b.deliver(Event::Timer(id));
        }
        let mut out = Vec::new();
        b.gesture.poll(now, &mut out);
        b.deliver_all(out);
        if let Some((sym, txt, next)) = b.repeat.clone() {
            if now >= next {
                b.repeat = Some((sym, txt.clone(), now + REPEAT_RATE));
                b.deliver(Event::Key { sym, pressed: true, text: txt });
            }
        }
        b.apply_requests();

        if b.configured && !b.frame_pending && (b.ctx.dirty || b.ctx.anim) {
            if b.ctx.anim {
                // тик анимации: dt от прошлого кадра
                b.ctx.anim = false;
                let dt = 16;
                b.deliver(Event::Tick { dt });
            }
            b.apply_requests();
            b.draw();
        }
    }
    Ok(())
}

trait ConnFd {
    fn as_fd_raw(&self) -> i32;
}
impl ConnFd for Connection {
    fn as_fd_raw(&self) -> i32 {
        use std::os::fd::AsFd;
        self.backend().poll_fd().as_fd().as_raw_fd()
    }
}

// ---------- обработчики sctk ----------
impl CompositorHandler for Backend {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        self.int_scale = f.max(1);
        if self.viewport.is_none() {
            self.resized();
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Backend {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for Backend {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        let mut changed = !self.configured;
        if let (Some(w), Some(h)) = c.new_size {
            if self.lw != w.get() || self.lh != h.get() {
                changed = true;
            }
            self.lw = w.get();
            self.lh = h.get();
        }
        self.configured = true;
        if changed {
            self.resized();
        }
        self.ctx.dirty = true;
    }
}

impl SeatHandler for Backend {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.ti.is_none() {
            if let Some(m) = &self.ti_mgr {
                self.ti = Some(m.get_text_input(&seat, qh, ()));
            }
        }
    }
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        match cap {
            Capability::Touch if self.touch.is_none() => self.touch = self.seat.get_touch(qh, &seat).ok(),
            Capability::Pointer if self.pointer.is_none() => self.pointer = self.seat.get_pointer(qh, &seat).ok(),
            Capability::Keyboard if self.keyboard.is_none() => self.keyboard = self.seat.get_keyboard(qh, &seat, None).ok(),
            _ => {}
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        match cap {
            Capability::Touch => {
                if let Some(t) = self.touch.take() {
                    t.release();
                }
            }
            Capability::Pointer => {
                if let Some(p) = self.pointer.take() {
                    p.release();
                }
            }
            Capability::Keyboard => {
                if let Some(k) = self.keyboard.take() {
                    k.release();
                }
            }
            _ => {}
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl TouchHandler for Backend {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, time: u32, _: wl_surface::WlSurface, id: i32, pos: (f64, f64)) {
        if self.touch_id.is_none() {
            self.touch_id = Some(id);
            self.pointer_down(pos.0 as f32, pos.1 as f32, time);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, time: u32, id: i32) {
        if self.touch_id == Some(id) {
            self.touch_id = None;
            // координаты последнего Move: берём из жеста через Up в той же точке
            let (x, y) = self.gesture_last();
            self.pointer_up(x, y, time);
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, time: u32, id: i32, pos: (f64, f64)) {
        if self.touch_id == Some(id) {
            self.pointer_move(pos.0 as f32, pos.1 as f32, time);
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.touch_id = None;
        self.pointer_cancel();
    }
}

impl Backend {
    fn gesture_last(&self) -> (f32, f32) {
        self.gesture.last_pos()
    }
}

impl PointerHandler for Backend {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Press { time, .. } => self.pointer_down(x, y, time),
                PointerEventKind::Release { time, .. } => self.pointer_up(x, y, time),
                PointerEventKind::Motion { time } => self.pointer_move(x, y, time),
                PointerEventKind::Axis { vertical, horizontal, .. } => {
                    let (dx, dy) = (horizontal.absolute as f32, vertical.absolute as f32);
                    self.deliver(Event::Wheel { x, y, dx, dy });
                }
                _ => {}
            }
        }
    }
}

impl KeyboardHandler for Backend {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        self.deliver(Event::Focus(true));
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {
        self.repeat = None;
        self.deliver(Event::Focus(false));
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        let sym = e.keysym.raw();
        let txt = e.utf8.filter(|s| !s.chars().all(|c| c.is_control()));
        // повторяем только редактирующие клавиши и печатные символы
        self.repeat = Some((sym, txt.clone(), now_ms() + REPEAT_DELAY));
        self.deliver(Event::Key { sym, pressed: true, text: txt });
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        let sym = e.keysym.raw();
        if self.repeat.as_ref().map(|r| r.0) == Some(sym) {
            self.repeat = None;
        }
        self.deliver(Event::Key { sym, pressed: false, text: None });
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: Modifiers, _: u32) {}
}

impl ShmHandler for Backend {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Backend {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

// ---------- протоколы ----------
impl Dispatch<wp_viewporter::WpViewporter, ()> for Backend {
    fn event(_: &mut Self, _: &wp_viewporter::WpViewporter, _: wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_viewport::WpViewport, ()> for Backend {
    fn event(_: &mut Self, _: &wp_viewport::WpViewport, _: wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fsm::WpFractionalScaleManagerV1, ()> for Backend {
    fn event(_: &mut Self, _: &fsm::WpFractionalScaleManagerV1, _: fsm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fs::WpFractionalScaleV1, ()> for Backend {
    fn event(b: &mut Self, _: &fs::WpFractionalScaleV1, e: fs::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let fs::Event::PreferredScale { scale } = e {
            b.scale = scale as f64 / 120.0;
            b.resized();
        }
    }
}
impl Dispatch<tim::ZwpTextInputManagerV3, ()> for Backend {
    fn event(_: &mut Self, _: &tim::ZwpTextInputManagerV3, _: tim::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ti::ZwpTextInputV3, ()> for Backend {
    fn event(b: &mut Self, _: &ti::ZwpTextInputV3, e: ti::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ti::Event::Enter { .. } => {
                b.ti_entered = true;
                if b.ctx.text_state {
                    b.sync_text_input();
                }
            }
            ti::Event::Leave { .. } => b.ti_entered = false,
            ti::Event::PreeditString { text, .. } => b.ti_pending.preedit = Some(text.unwrap_or_default()),
            ti::Event::CommitString { text } => b.ti_pending.commit = Some(text.unwrap_or_default()),
            ti::Event::DeleteSurroundingText { before_length, after_length } => b.ti_pending.del = Some((before_length, after_length)),
            ti::Event::Done { .. } => {
                let p = std::mem::take(&mut b.ti_pending);
                // порядок по протоколу: удаление, вставка, preedit
                if let Some((before, after)) = p.del {
                    b.deliver(Event::DeleteSurrounding { before, after });
                }
                if let Some(t) = p.commit {
                    if !t.is_empty() {
                        b.deliver(Event::Commit(t));
                    }
                }
                if let Some(t) = p.preedit {
                    b.deliver(Event::Preedit(t));
                }
            }
            _ => {}
        }
    }
}

delegate_compositor!(Backend);
delegate_output!(Backend);
delegate_shm!(Backend);
delegate_seat!(Backend);
delegate_touch!(Backend);
delegate_pointer!(Backend);
delegate_keyboard!(Backend);
delegate_xdg_shell!(Backend);
delegate_xdg_window!(Backend);
delegate_registry!(Backend);

/// Размер буфера в физических пикселях. Логический размер от композитора округлён (393 dp), поэтому
/// round(393*2.75)=1081, а в выводе 1080. Если результат отличается от текущего режима wl_output не более чем на 1 px,
/// берём ровно размер вывода.
fn buffer_px(lw: f64, lh: f64, s: f64, out: Option<(i32, i32)>) -> (u32, u32) {
    let (mut pw, mut ph) = ((lw * s).round() as u32, (lh * s).round() as u32);
    if let Some((ow, oh)) = out {
        if ow > 0 && oh > 0 && (pw as i32 - ow).abs() <= 1 && (ph as i32 - oh).abs() <= 1 {
            pw = ow as u32;
            ph = oh as u32;
        }
    }
    (pw, ph)
}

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
