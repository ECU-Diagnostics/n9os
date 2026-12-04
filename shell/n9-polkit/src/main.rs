// n9-polkit: polkit-агент для N9OS. Регистрируется в Authority (системная шина, subject = unix-session),
// запросы пароля/PIN показывает окном xdg (светлая Breeze, карточка, цифровая панель) и отдаёт helper-у polkit.
// Без Wayland работает без экрана: запросы отклоняются, регистрация остаётся.
mod agent;
mod helper;
mod ui;

use agent::{abort, AgentIface, Cmd, Ev, Notifier};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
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
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicI32};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use n9_gfx::present::{buffer_px, GpuWin};
use n9_gfx::{Canvas, Ctx, Event as GfxEvent, Gfx};
use ui::{Dialog, Key, SecretKind};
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

/// Один запрос авторизации (показывается по очереди, первый в списке — на экране).
struct Req {
    cookie: String,
    cmd: Sender<Cmd>,
    pid: Arc<AtomicI32>,
    cancelled: Arc<AtomicBool>,
    dlg: Dialog,
}

impl Req {
    fn abort(&self) {
        abort(&self.pid, &self.cmd, &self.cancelled);
    }
}

/// События text-input-v3 копятся до Done. Секрет сюда не логируем.
#[derive(Default)]
struct TiPending {
    commit: Option<String>,
    del: Option<(u32, u32)>,
}

struct App {
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    shm: Shm,
    pool: SlotPool,
    compositor: CompositorState,
    xdg: XdgShell,
    viewporter: Option<wp_viewporter::WpViewporter>,
    fsmgr: Option<fsm::WpFractionalScaleManagerV1>,
    win: Option<Window>,
    viewport: Option<wp_viewport::WpViewport>,
    fsobj: Option<fs::WpFractionalScaleV1>,
    scale: f64,
    int_scale: i32,
    lw: u32,
    lh: u32,
    configured: bool,
    dirty: bool,
    gfx: Gfx,
    gpu: Option<GpuWin>,
    reqs: Vec<Req>,
    pressed: Option<Key>,
    last: (f32, f32),
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    ti_mgr: Option<tim::ZwpTextInputManagerV3>,
    ti: Option<ti::ZwpTextInputV3>,
    ti_entered: bool,
    /// input-method уже enable. Выключаем на PIN и когда диалога нет.
    ti_on: bool,
    /// Последний surrounding (тот же секрет, что в поле). В лог не пишем.
    ti_sent: String,
    ti_rect: (i32, i32, i32, i32),
    ti_pending: TiPending,
    /// Момент, когда у видимого запроса ошибка стала непустой (0 — тряски нет).
    shake_at: u64,
    t0: Instant,
    ev_rx: Receiver<Ev>,
    wake_r: UnixStream,
}

impl App {
    fn now_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    fn eff_scale(&self) -> f64 {
        if self.viewport.is_some() {
            self.scale
        } else {
            self.int_scale as f64
        }
    }

    /// Окно создаётся при первом запросе и уничтожается, когда запросов нет (покоя — без окна).
    fn sync_window(&mut self, qh: &QueueHandle<Self>) {
        if self.reqs.is_empty() {
            if self.win.is_some() {
                // EGL-поверхность живёт на wl_surface окна: убрать до уничтожения окна
                if let Some(g) = self.gpu.as_mut() {
                    g.drop_surface();
                }
                self.win = None;
                if let Some(f) = self.fsobj.take() {
                    f.destroy();
                }
                if let Some(v) = self.viewport.take() {
                    v.destroy();
                }
                self.configured = false;
            }
            return;
        }
        if self.win.is_none() {
            let surface = self.compositor.create_surface(qh);
            if let (Some(v), Some(m)) = (&self.viewporter, &self.fsmgr) {
                self.fsobj = Some(m.get_fractional_scale(&surface, qh, ()));
                self.viewport = Some(v.get_viewport(&surface, qh, ()));
            }
            let w = self.xdg.create_window(surface, WindowDecorations::None, qh);
            w.set_title("Подтверждение");
            w.set_app_id("n9-polkit");
            w.set_maximized();
            w.commit();
            self.win = Some(w);
            self.configured = false;
        }
        self.dirty = true;
    }

    /// Пароль: zwp_text_input_v3 (purpose Password, hint SensitiveData|HiddenText).
    /// PIN и закрытый диалог — disable. Секрет в лог не пишем.
    fn sync_text(&mut self) {
        let Some(t) = self.ti.clone() else { return };
        if !self.ti_entered {
            return;
        }
        let want = self
            .reqs
            .first()
            .map(|r| r.dlg.awaiting && r.dlg.kind() == SecretKind::Password)
            .unwrap_or(false);
        if !want {
            if self.ti_on {
                t.disable();
                t.commit();
                self.ti_on = false;
                self.ti_sent.clear();
                self.ti_rect = (0, 0, 0, 0);
            }
            return;
        }
        let rect = self.password_cursor_rect();
        let pin = self.reqs[0].dlg.pin.clone();
        let fresh = !self.ti_on;
        if fresh {
            t.enable();
            t.set_content_type(
                ti::ContentHint::SensitiveData | ti::ContentHint::HiddenText,
                ti::ContentPurpose::Password,
            );
        }
        let mut changed = fresh;
        if fresh || rect != self.ti_rect {
            t.set_cursor_rectangle(rect.0, rect.1, rect.2.max(1), rect.3.max(1));
            self.ti_rect = rect;
            changed = true;
        }
        if fresh || pin != self.ti_sent {
            let n = pin.len() as i32;
            t.set_surrounding_text(pin.clone(), n, n);
            self.ti_sent = pin;
            changed = true;
        }
        if changed {
            t.commit();
            self.ti_on = true;
        }
    }

    /// Прямоугольник поля пароля в координатах поверхности (логические dp).
    fn password_cursor_rect(&mut self) -> (i32, i32, i32, i32) {
        let (message, mode, action_id) = match self.reqs.first() {
            Some(r) => (r.dlg.message.clone(), r.dlg.mode, r.dlg.action_id.clone()),
            None => return (0, 0, 1, 1),
        };
        let d = Dialog { message, mode, action_id, ..Dialog::default() };
        let s = self.eff_scale() as f32;
        let l = ui::layout(&mut self.gfx, s, self.lw as f32, self.lh as f32, &d);
        let [x, y, w, h] = l.field;
        (x.round() as i32, y.round() as i32, w.round().max(1.0) as i32, h.round().max(1.0) as i32)
    }

    /// Done text-input: сначала delete, потом CommitString дописывает секрет.
    fn apply_ti_done(&mut self) {
        let p = std::mem::take(&mut self.ti_pending);
        let password = self.reqs.first().map(|r| r.dlg.kind() == SecretKind::Password).unwrap_or(false);
        if !password {
            return;
        }
        if let Some((before, _)) = p.del {
            if let Some(front) = self.reqs.first_mut() {
                if front.dlg.awaiting && before > 0 {
                    ui::pop_secret_bytes(&mut front.dlg.pin, before);
                    front.dlg.error.clear();
                    self.dirty = true;
                }
            }
        }
        if let Some(text) = p.commit {
            let enter = !text.is_empty() && text.chars().all(|c| c == '\n' || c == '\r');
            if enter {
                self.act(Key::Ok);
            } else if !text.is_empty() {
                self.type_chars(&text);
            }
        }
    }

    fn draw(&mut self) {
        if !self.configured || self.reqs.is_empty() {
            return;
        }
        let Some(win) = self.win.as_ref() else { return };
        let s = self.eff_scale();
        let (pw, ph) = buffer_px(self.lw as f64, self.lh as f64, s, output_px(&self.output));
        if pw == 0 || ph == 0 {
            return;
        }
        let (lw, lh) = (self.lw, self.lh);
        let shake = ui::shake_offset(self.now_ms(), self.shake_at);
        let surf = win.wl_surface().clone();
        let viewport = self.viewport.clone();
        let int_scale = self.int_scale;
        let set_scale = |surf: &wl_surface::WlSurface| {
            if let Some(vp) = &viewport {
                surf.set_buffer_scale(1);
                vp.set_destination(lw as i32, lh as i32);
            } else {
                surf.set_buffer_scale(int_scale);
            }
        };
        if let Some(gpu) = self.gpu.as_mut() {
            let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
            let dlg = &self.reqs[0].dlg;
            let pressed = self.pressed;
            let r = gpu.render(
                sp,
                pw,
                ph,
                s as f32,
                &mut self.gfx,
                |c| ui::draw(c, lw as f32, lh as f32, dlg, pressed, shake),
                || set_scale(&surf),
            );
            match r {
                Ok(()) => {
                    self.dirty = false;
                    return;
                }
                Err(e) => {
                    eprintln!("n9-polkit: GPU-кадр не удался ({e}); переходим на wl_shm");
                    self.gpu = None;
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
            ui::draw(&mut c, lw as f32, lh as f32, &self.reqs[0].dlg, self.pressed, shake);
        }
        if !abgr {
            n9_gfx::present::swap_rb(canvas);
        }
        set_scale(&surf);
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        let _ = buffer.attach_to(&surf);
        win.commit();
        self.dirty = false;
    }

    fn hit(&mut self, x: f32, y: f32) -> Option<Key> {
        let s = self.eff_scale() as f32;
        let d = &self.reqs.first()?.dlg;
        ui::hit(&mut self.gfx, s, self.lw as f32, self.lh as f32, d, x, y)
    }

    fn take_req(&mut self, i: usize) -> Req {
        if i == 0 {
            self.shake_at = 0;
        }
        self.reqs.remove(i)
    }

    fn act(&mut self, k: Key) {
        if k == Key::Cancel {
            if !self.reqs.is_empty() {
                let r = self.take_req(0);
                r.abort();
            }
            self.dirty = true;
            return;
        }
        let Some(front) = self.reqs.first_mut() else { return };
        match k {
            Key::Digit(n) => {
                if front.dlg.awaiting && ui::push_secret(&mut front.dlg.pin, (b'0' + n) as char) {
                    front.dlg.error.clear();
                }
            }
            Key::Back => {
                front.dlg.pin.pop();
            }
            Key::Ok => {
                if front.dlg.awaiting && !front.dlg.pin.is_empty() {
                    let pin = std::mem::take(&mut front.dlg.pin);
                    front.dlg.awaiting = false;
                    front.dlg.prompt.clear();
                    let _ = front.cmd.send(Cmd::Respond(pin));
                }
            }
            Key::Cancel => {}
        }
        self.dirty = true;
    }

    /// Печатные символы с клавиатуры. Enter сюда не попадает. В лог секрет не пишем.
    fn type_chars(&mut self, s: &str) {
        let Some(front) = self.reqs.first_mut() else { return };
        if !front.dlg.awaiting {
            return;
        }
        let mut changed = false;
        for ch in s.chars() {
            if ui::push_secret(&mut front.dlg.pin, ch) {
                changed = true;
            } else if !ch.is_control() {
                break;
            }
        }
        if changed {
            front.dlg.error.clear();
            self.dirty = true;
        }
    }

    /// Пока тряска жива — будим poll, чтобы поле сдвинулось. В простое timeout = -1.
    fn frame_wait(&mut self) -> i32 {
        if self.shake_at == 0 || self.reqs.is_empty() {
            self.shake_at = 0;
            return -1;
        }
        let age = self.now_ms().saturating_sub(self.shake_at);
        if age > 450 {
            self.shake_at = 0;
            return -1;
        }
        self.dirty = true;
        16
    }

    fn handle_ev(&mut self, ev: Ev) {
        match ev {
            Ev::Begin(b) => {
                eprintln!("n9-polkit: запрос авторизации {}", b.action);
                let mut dlg = Dialog { message: b.message, action_id: b.action, ..Default::default() };
                sync_kind(&mut dlg);
                self.reqs.push(Req { cookie: b.cookie, cmd: b.cmd, pid: b.pid, cancelled: b.cancelled, dlg });
            }
            Ev::Cancel(c) => {
                if let Some(i) = self.reqs.iter().position(|r| r.cookie == c) {
                    self.take_req(i).abort();
                }
            }
            Ev::Prompt { cookie, text } => {
                if let Some(r) = self.reqs.iter_mut().find(|r| r.cookie == cookie) {
                    r.dlg.awaiting = true;
                    r.dlg.prompt = text;
                    r.dlg.pin.clear();
                    sync_kind(&mut r.dlg);
                }
            }
            Ev::Info { cookie, text } => {
                if let Some(r) = self.reqs.iter_mut().find(|r| r.cookie == cookie) {
                    r.dlg.info = text;
                }
            }
            Ev::Error { cookie, text } => {
                let front = self.reqs.first().map(|r| r.cookie == cookie).unwrap_or(false);
                if let Some(r) = self.reqs.iter_mut().find(|r| r.cookie == cookie) {
                    let fresh = r.dlg.error.is_empty() && !text.is_empty();
                    r.dlg.error = text;
                    if fresh && front {
                        self.shake_at = self.now_ms().max(1);
                    }
                }
            }
            Ev::Done { cookie } => {
                if self.reqs.first().map(|r| r.cookie == cookie).unwrap_or(false) {
                    self.shake_at = 0;
                }
                self.reqs.retain(|r| r.cookie != cookie);
            }
        }
        self.dirty = true;
    }

    fn down(&mut self, x: f32, y: f32) {
        self.last = (x, y);
        self.pressed = self.hit(x, y);
        self.dirty = true;
    }

    fn motion(&mut self, x: f32, y: f32) {
        self.last = (x, y);
        if self.pressed.is_some() && self.hit(x, y) != self.pressed {
            self.pressed = None;
            self.dirty = true;
        }
    }

    fn up(&mut self) {
        if let Some(k) = self.pressed.take() {
            let (x, y) = self.last;
            if self.hit(x, y) == Some(k) {
                self.act(k);
            }
        }
        self.dirty = true;
    }
}

/// Пароль, если подсказка помощника или текст запроса про пароль и без «pin».
fn sync_kind(dlg: &mut Dialog) {
    let password = ui::classify_prompt(&dlg.message) == SecretKind::Password
        || ui::classify_prompt(&dlg.prompt) == SecretKind::Password;
    dlg.mode = if password { SecretKind::Password } else { SecretKind::Pin };
}

/// Кадр N9_DUMP: N9_VIEW=pin (по умолчанию) или password.
struct DumpApp(Dialog);
impl n9_gfx::App for DumpApp {
    fn draw(&mut self, c: &mut Canvas, cx: &mut Ctx) {
        // логический размер окна как у композитора (целые dp: 393×816), а не 1080/2.75=392.7: раскладка не плывёт
        ui::draw(c, cx.w.round(), cx.h.round(), &self.0, None, 0.0);
    }
    fn event(&mut self, _: GfxEvent, _: &mut Ctx) -> bool {
        false
    }
}

/// Отладка без экрана: N9_DUMP=кадр.png — кадр диалога и выход. Wayland не нужен.
fn dump(path: &str) {
    let view = std::env::var("N9_VIEW").unwrap_or_else(|_| "pin".into());
    // Нет переменной — id не выдумываем: старый дамп остаётся без строки.
    let action_id = std::env::var("N9_POLKIT_ACTION").unwrap_or_default();
    let d = if view.eq_ignore_ascii_case("password") {
        Dialog {
            message: "Введите пароль администратора".into(),
            awaiting: true,
            mode: SecretKind::Password,
            action_id,
            ..Default::default()
        }
    } else {
        Dialog {
            message: "Приложение «Настройки» запрашивает права администратора для изменения системных параметров.".into(),
            pin: "1234".into(),
            awaiting: true,
            prompt: "Введите PIN-код".into(),
            mode: SecretKind::Pin,
            action_id,
            ..Default::default()
        }
    };
    if let Err(e) = n9_gfx::dump::dump_env(Box::new(DumpApp(d)), path) {
        eprintln!("n9-polkit: N9_DUMP: {e}");
        std::process::exit(1);
    }
}

fn run_headless(rx: Receiver<Ev>) {
    for ev in rx {
        match ev {
            Ev::Begin(b) => {
                eprintln!("n9-polkit: нет экрана, запрос {} отклонён", b.action);
                abort(&b.pid, &b.cmd, &b.cancelled);
            }
            Ev::Cancel(_) | Ev::Prompt { .. } | Ev::Info { .. } | Ev::Error { .. } | Ev::Done { .. } => {}
        }
    }
}

fn main() {
    if let Ok(p) = std::env::var("N9_DUMP") {
        return dump(&p);
    }
    let (tx, rx) = channel::<Ev>();
    let (wake_r, wake_w) = UnixStream::pair().expect("self-pipe");
    wake_r.set_nonblocking(true).ok();
    wake_w.set_nonblocking(true).ok();
    let notifier = Notifier { tx, wake: Arc::new(Mutex::new(wake_w)) };

    let conn = match zbus::blocking::Connection::system() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("n9-polkit: нет системной шины: {e}");
            std::process::exit(1);
        }
    };
    let iface = AgentIface { notifier: notifier.clone(), conn: conn.clone() };
    if let Err(e) = conn.object_server().at(agent::AGENT_PATH, iface) {
        eprintln!("n9-polkit: объект агента не экспортирован: {e}");
        std::process::exit(1);
    }
    // сессия может стать active позже старта службы (greetd): ждём до ~60 с, а не падаем сразу
    let mut sid = agent::session_id(&conn);
    for _ in 0..30 {
        if sid.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
        sid = agent::session_id(&conn);
    }
    let Some(sid) = sid else {
        eprintln!("n9-polkit: не найдена активная сессия пользователя");
        std::process::exit(1);
    };
    if let Err(e) = agent::register(&conn, &sid) {
        eprintln!("n9-polkit: регистрация в polkit не удалась: {e}");
        std::process::exit(1);
    }
    eprintln!("n9-polkit: агент зарегистрирован, сессия {sid}");

    let wl = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("n9-polkit: нет Wayland ({e}), работаю без экрана");
            drop(wake_r);
            return run_headless(rx);
        }
    };
    run_wayland(wl, rx, wake_r);
}

fn run_wayland(conn: Connection, rx: Receiver<Ev>, wake_r: UnixStream) {
    let (globals, mut eq) = registry_queue_init::<App>(&conn).expect("реестр");
    let qh = eq.handle();
    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor");
    let xdg = XdgShell::bind(&globals, &qh).expect("xdg_shell");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm");
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let ti_mgr: Option<tim::ZwpTextInputManagerV3> = globals.bind(&qh, 1..=1, ()).ok();
    let pool = SlotPool::new(4096, &shm).expect("пул shm");
    let mut gfx = Gfx::new().expect("шрифты n9-gfx");
    let gpu = if n9_gfx::present::gpu_wanted() {
        let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
        match GpuWin::new(dpy, &mut gfx) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("n9-polkit: shm-fallback (GPU недоступен: {e})");
                None
            }
        }
    } else {
        eprintln!("n9-polkit: cpu (N9_GPU=0)");
        None
    };
    let mut app = App {
        registry: RegistryState::new(&globals),
        seat: SeatState::new(&globals, &qh),
        output: OutputState::new(&globals, &qh),
        shm,
        pool,
        compositor,
        xdg,
        viewporter,
        fsmgr,
        win: None,
        viewport: None,
        fsobj: None,
        scale: 2.75,
        int_scale: 1,
        lw: 393,
        lh: 816,
        configured: false,
        dirty: false,
        gfx,
        gpu,
        reqs: Vec::new(),
        pressed: None,
        last: (0.0, 0.0),
        touch: None,
        pointer: None,
        keyboard: None,
        ti_mgr,
        ti: None,
        ti_entered: false,
        ti_on: false,
        ti_sent: String::new(),
        ti_rect: (0, 0, 0, 0),
        ti_pending: TiPending::default(),
        shake_at: 0,
        t0: Instant::now(),
        ev_rx: rx,
        wake_r,
    };

    loop {
        let _ = eq.flush();
        if eq.dispatch_pending(&mut app).is_err() {
            break;
        }
        let mut buf = [0u8; 64];
        while matches!(app.wake_r.read(&mut buf), Ok(n) if n > 0) {}
        while let Ok(ev) = app.ev_rx.try_recv() {
            app.handle_ev(ev);
        }
        app.sync_text();
        app.sync_window(&qh);
        if app.dirty {
            app.draw();
        }
        let wait_ms = app.frame_wait();
        let _ = eq.flush();
        if let Some(guard) = eq.prepare_read() {
            let mut fds = [
                libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: app.wake_r.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            ];
            let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, wait_ms) };
            if r > 0 && fds[0].revents != 0 {
                if guard.read().is_err() {
                    break;
                }
            } else {
                drop(guard);
            }
        }
    }
}

// ---------- обработчики sctk ----------
impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        self.int_scale = f.max(1);
        if self.viewport.is_none() {
            self.dirty = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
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
        // закрытие окна композитором = отмена текущего запроса, а не выход из агента
        if !self.reqs.is_empty() {
            let r = self.take_req(0);
            r.abort();
        }
        self.dirty = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        if let (Some(w), Some(h)) = c.new_size {
            self.lw = w.get();
            self.lh = h.get();
        }
        self.configured = true;
        self.dirty = true;
    }
}

impl SeatHandler for App {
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
        if cap == Capability::Touch && self.touch.is_none() {
            self.touch = self.seat.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat.get_pointer(qh, &seat).ok();
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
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
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: wl_surface::WlSurface,
        id: i32,
        pos: (f64, f64),
    ) {
        if id == 0 {
            self.down(pos.0 as f32, pos.1 as f32);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if id == 0 {
            self.up();
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, pos: (f64, f64)) {
        if id == 0 {
            self.motion(pos.0 as f32, pos.1 as f32);
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.pressed = None;
        self.dirty = true;
    }
}

impl KeyboardHandler for App {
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
        // Enter не печатается в секрет: это подтверждение. Символы в лог не пишем.
        if event.keysym == Keysym::Escape {
            self.act(Key::Cancel);
            return;
        }
        if event.keysym == Keysym::Return || event.keysym == Keysym::KP_Enter {
            self.act(Key::Ok);
            return;
        }
        if event.keysym == Keysym::BackSpace {
            self.act(Key::Back);
            return;
        }
        if let Some(s) = event.utf8.as_deref() {
            if !s.chars().all(|ch| ch.is_control()) {
                self.type_chars(s);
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

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                // Левая и правая — одно касание: hit не смотрит номер кнопки.
                PointerEventKind::Press { .. } => self.down(x, y),
                PointerEventKind::Release { .. } => self.up(),
                PointerEventKind::Motion { .. } => self.motion(x, y),
                _ => {}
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

// ---------- протоколы масштаба ----------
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
impl Dispatch<tim::ZwpTextInputManagerV3, ()> for App {
    fn event(
        _: &mut Self,
        _: &tim::ZwpTextInputManagerV3,
        _: tim::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ti::ZwpTextInputV3, ()> for App {
    fn event(app: &mut Self, _: &ti::ZwpTextInputV3, e: ti::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ti::Event::Enter { .. } => app.ti_entered = true,
            ti::Event::Leave { .. } => {
                app.ti_entered = false;
                app.ti_on = false;
                app.ti_sent.clear();
                app.ti_pending = TiPending::default();
            }
            ti::Event::PreeditString { .. } => {}
            ti::Event::CommitString { text } => app.ti_pending.commit = Some(text.unwrap_or_default()),
            ti::Event::DeleteSurroundingText { before_length, after_length } => {
                app.ti_pending.del = Some((before_length, after_length));
            }
            ti::Event::Done { .. } => app.apply_ti_done(),
            _ => {}
        }
    }
}
delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_touch!(App);
delegate_keyboard!(App);
delegate_pointer!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);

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
        assert_eq!(buffer_px(393.0, 851.0, 2.75, None), (1081, 2340));
        assert_eq!(buffer_px(393.0, 851.0, 2.75, Some((1080, 2340))), (1080, 2340));
        assert_eq!(buffer_px(300.0, 400.0, 2.75, Some((1080, 2340))), (825, 1100));
    }
}
