// n9-lock: экран блокировки N9OS через ext-session-lock-v1.
//   n9-lock            — заблокировать сразу (процесс живёт, пока не введён верный PIN)
//   n9-lock --daemon   — слушать logind Session.Lock и запускать блокировку (+ блокировать при старте;
//                        --no-initial-lock отключает)
// БЕЗОПАСНОСТЬ: unlock вызывается ТОЛЬКО после положительного ответа PAM. Любая ошибка/падение —
// выход без unlock: по протоколу сессия остаётся заблокированной.
mod dbus;
mod notify;
mod ime;
mod pam;
mod pin;
mod present;
mod ui;

use dbus::Card;
use n9_gfx::present::{gpu_explicit, gpu_wanted, GpuOff, GpuWin};
use n9_gfx::{Canvas, Gfx};
use pin::{Entry, Key, PinState};
use present::Presenter;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_session_lock, delegate_shm, delegate_touch,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface, SessionLockSurfaceConfigure,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::os::fd::AsRawFd;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use ui::{MediaKey, MediaPlay, Shortcut, Tm, Ui};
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

const PAM_SERVICE: &str = "n9-lock";
const ANIM_MS: u64 = 240;
const IDLE_CLOSE_MS: u64 = 20_000;

// ---------- пробуждение главного цикла из потоков ----------
struct Wake(i32);
impl Wake {
    fn new() -> Arc<Wake> {
        Arc::new(Wake(unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) }))
    }
    fn kick(&self) {
        let v: u64 = 1;
        unsafe { libc::write(self.0, &v as *const u64 as *const _, 8) };
    }
    fn drain(&self) {
        let mut v: u64 = 0;
        unsafe { libc::read(self.0, &mut v as *mut u64 as *mut _, 8) };
    }
}

enum Msg {
    Notifs(Vec<Card>),
    Pam(bool),
    Media(Option<dbus::NowPlaying>),
}

const EMERG_ARM_MS: u64 = 3000;
/// linux/input-event-codes.h. Правая кнопка — то же действие, что левая.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
/// Только этот файл. Не backlight, не debugfs, не /dev/mem.
const TORCH_NODE: &str = "/sys/class/leds/white:flash/brightness";

fn mono_ms() -> u64 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Undecided,
    SwipeUp,
    SwipeDown,
    Button,
    Dead,
}

struct Press {
    x0: f32,
    y0: f32,
    last_y: f32,
    last_t: u64,
    vy: f32,
    mode: Mode,
}

/// События zwp_text_input_v3 до Done. Секрет в commit не логировать.
#[derive(Default)]
struct TiPending {
    commit: Option<String>,
    before: Option<u32>,
}

struct App {
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    shm: Shm,
    compositor: CompositorState,
    lock_state: SessionLockState,
    lock: Option<SessionLock>,
    lock_surface: Option<SessionLockSurface>,
    viewport: Option<wp_viewport::WpViewport>,
    pool: SlotPool,
    gfx: Gfx,
    out: Presenter<GpuWin>,
    abgr: bool,
    scale: f64,
    lw: u32,
    lh: u32,
    configured: bool,
    locked: bool,
    dirty: bool,
    frame_pending: Option<u64>,
    want_unlock: bool,
    ui: Ui,
    pin: PinState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// Кнопка мыши, которая держит жест. Правая = левая.
    ptr_btn: Option<u32>,
    press: Option<Press>,
    anim: Option<(f32, f32, u64)>, // from, to, t0
    last_input: u64,
    user: String,
    tx: mpsc::Sender<Msg>,
    wake: Arc<Wake>,
    qh: QueueHandle<App>,
    ti_mgr: Option<tim::ZwpTextInputManagerV3>,
    ti: Option<ti::ZwpTextInputV3>,
    ti_entered: bool,
    /// (режим пароля, копия секрета для surrounding). Не логировать.
    ti_sent: Option<(bool, String)>,
    ti_pending: TiPending,
}

impl App {
    fn pin_visible(&self) -> bool {
        match self.anim {
            Some((_, to, _)) => to >= 0.5,
            None => self.ui.open >= 0.5,
        }
    }

    fn animate_to(&mut self, to: f32, now: u64) {
        if to < 0.5 {
            self.pin.clear();
        }
        self.anim = Some((self.ui.open, to, now));
        self.dirty = true;
    }

    fn tick(&mut self, now: u64) {
        if let Some((from, to, t0)) = self.anim {
            let k = ((now.saturating_sub(t0)) as f32 / ANIM_MS as f32).min(1.0);
            self.ui.open = from + (to - from) * pin::ease_out(k);
            self.dirty = true;
            if k >= 1.0 {
                self.ui.open = to;
                self.anim = None;
            }
        }
        if self.pin.shake_active(now) {
            self.dirty = true;
        }
        if self.ui.emerg_armed_until != 0 && now >= self.ui.emerg_armed_until {
            self.ui.emerg_armed_until = 0; // взвод истёк — вернуть обычную пилюлю
            self.dirty = true;
        }
        let tm = Tm::now();
        if tm.min != self.ui.tm.min || tm.hour != self.ui.tm.hour || tm.mday != self.ui.tm.mday {
            self.ui.tm = tm;
            self.dirty = true;
        }
        if self.pin_visible() && self.pin.auto_due(now) {
            self.key(Key::Ok, now); // PIN без галочки: известная длина или пауза ввода
        }
        if self.pin.blocked(now) && self.pin_visible() {
            self.dirty = true; // обратный отсчёт (раз в секунду, см. timeout)
        }
        if self.pin_visible() && self.anim.is_none() && !self.pin.pending() && now.saturating_sub(self.last_input) > IDLE_CLOSE_MS {
            self.animate_to(0.0, now);
        }
    }

    fn eff_scale(&self) -> f64 {
        self.scale
    }

    fn draw(&mut self, now: u64) {
        let Some(ls) = self.lock_surface.clone() else { return };
        let s = self.eff_scale();
        let (pw, ph) = buffer_px(self.lw as f64, self.lh as f64, s, output_px(&self.output));
        if pw == 0 || ph == 0 {
            return;
        }
        let surf = ls.wl_surface().clone();
        let (lw, lh) = (self.lw, self.lh);
        let qh = self.qh.clone();
        let viewport = self.viewport.clone();
        // Поля раздельно: обе ветки используют одни и те же ui/gfx/pool через общий контекст.
        let App { out, gfx, ui, pin, pool, abgr, .. } = self;
        let abgr = *abgr;
        let pin: &PinState = pin;
        let via = out.present(
            now,
            &mut (ui, gfx, pool),
            |g, (ui, gfx, _)| {
                let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
                g.render(
                    sp,
                    pw,
                    ph,
                    s as f32,
                    gfx,
                    |c| ui.draw(c, lw as f32, lh as f32, pin, now),
                    || {
                        // перед eglSwapBuffers: Mesa коммитит поверхность внутри swap
                        if let Some(vp) = &viewport {
                            surf.set_buffer_scale(1);
                            vp.set_destination(lw as i32, lh as i32);
                        }
                        surf.frame(&qh, surf.clone());
                    },
                )
            },
            |(ui, gfx, pool)| {
                let fmt = if abgr { wl_shm::Format::Abgr8888 } else { wl_shm::Format::Argb8888 };
                let Ok((buffer, canvas)) = pool.create_buffer(pw as i32, ph as i32, pw as i32 * 4, fmt) else { return };
                draw_cpu(ui, gfx, canvas, pw, ph, s as f32, lw as f32, lh as f32, pin, now, abgr);
                if let Some(vp) = &viewport {
                    surf.set_buffer_scale(1);
                    vp.set_destination(lw as i32, lh as i32);
                }
                surf.damage_buffer(0, 0, pw as i32, ph as i32);
                surf.frame(&qh, surf.clone());
                let _ = buffer.attach_to(&surf);
                surf.commit();
            },
        );
        let _ = via;
        self.frame_pending = Some(now);
        self.dirty = false;
    }

    // ----- ввод -----
    fn down(&mut self, x: f32, y: f32) {
        let now = mono_ms();
        self.last_input = now;
        let mut mode = Mode::Undecided;
        self.ui.pressed = None;
        if self.pin_visible() && self.anim.is_none() {
            let btns = pin::keypad(self.lw as f32, self.lh as f32, self.pin.entry());
            if let Some(k) = pin::hit(&btns, x, y) {
                self.ui.pressed = Some(k);
                mode = Mode::Button;
            }
        } else if self.anim.is_some() {
            mode = Mode::Dead;
        }
        self.press = Some(Press { x0: x, y0: y, last_y: y, last_t: now, vy: 0.0, mode });
        self.dirty = true;
    }

    fn motion(&mut self, x: f32, y: f32) {
        let now = mono_ms();
        let (lh, vis) = (self.lh as f32, self.pin_visible());
        let Some(p) = &mut self.press else { return };
        let dt = now.saturating_sub(p.last_t).max(1) as f32 / 1000.0;
        p.vy = 0.6 * p.vy + 0.4 * (y - p.last_y) / dt;
        p.last_y = y;
        p.last_t = now;
        let (dx, dy) = (x - p.x0, y - p.y0);
        match p.mode {
            Mode::Undecided => {
                if dy.abs() > 10.0 && dy.abs() > dx.abs() {
                    if !vis && dy < 0.0 {
                        p.mode = Mode::SwipeUp;
                    } else if vis && dy > 0.0 {
                        p.mode = Mode::SwipeDown;
                    } else {
                        p.mode = Mode::Dead;
                    }
                }
            }
            Mode::Button => {
                if dx.abs() > 36.0 || dy.abs() > 36.0 {
                    p.mode = Mode::Dead;
                    self.ui.pressed = None;
                    self.dirty = true;
                }
            }
            _ => {}
        }
        match p.mode {
            Mode::SwipeUp => {
                self.ui.open = pin::swipe_progress(dy, lh);
                self.dirty = true;
            }
            Mode::SwipeDown => {
                self.ui.open = 1.0 - pin::swipe_progress(-dy, lh);
                self.dirty = true;
            }
            _ => {}
        }
        self.last_input = now;
    }

    fn up(&mut self) {
        let now = mono_ms();
        self.last_input = now;
        let Some(p) = self.press.take() else { return };
        let pressed = self.ui.pressed.take();
        self.dirty = true;
        match p.mode {
            Mode::Button => {
                if let Some(k) = pressed {
                    self.key(k, now);
                }
            }
            Mode::SwipeUp => {
                let prog = self.ui.open;
                self.animate_to(if pin::swipe_commit(prog, p.vy) { 1.0 } else { 0.0 }, now);
            }
            Mode::SwipeDown => {
                let prog = 1.0 - self.ui.open;
                self.animate_to(if pin::swipe_commit(prog, -p.vy) { 0.0 } else { 1.0 }, now);
            }
            Mode::Undecided => {
                // Тап пальцем и кнопкой мыши: плеер и ярлыки не открывают лист и не снимают блокировку.
                if !self.pin_visible() && !self.hit_affordance(p.x0, p.y0) && p.y0 > self.lh as f32 - 110.0 {
                    self.animate_to(1.0, now); // тап по подсказке внизу
                }
            }
            _ => {}
        }
    }

    /// Координаты поверхности. Долгое нажатие — тот же hit, что короткий тап.
    fn hit_affordance(&mut self, x: f32, y: f32) -> bool {
        if let Some(k) = self.ui.media_hit(x, y) {
            self.media_cmd(k);
            return true;
        }
        if let Some(s) = self.ui.shortcut_hit(x, y) {
            self.on_shortcut(s);
            return true;
        }
        false
    }

    fn media_cmd(&self, key: MediaKey) {
        let cmd = match key {
            MediaKey::Prev => dbus::Cmd::Previous,
            MediaKey::Toggle => dbus::Cmd::PlayPause,
            MediaKey::Next => dbus::Cmd::Next,
        };
        // send_cmd сам уходит в поток: кадр не ждёт шину. Метаданные не логируем.
        dbus::send_cmd(cmd);
    }

    fn on_shortcut(&mut self, s: Shortcut) {
        match s {
            Shortcut::Camera => launch_camera(),
            Shortcut::Torch => {
                self.ui.torch_on = !self.ui.torch_on;
                write_torch(self.ui.torch_on);
                self.dirty = true;
            }
        }
    }

    fn key(&mut self, k: Key, now: u64) {
        match k {
            Key::Digit(d) => {
                if self.pin.push(d, now) && self.pin.auto_due(now) {
                    self.key(Key::Ok, now);
                    return;
                }
            }
            Key::Back => {
                self.pin.pop(now);
            }
            Key::Ok => {
                if let Some(mut digits) = self.pin.submit(now) {
                    let (user, tx, wake) = (self.user.clone(), self.tx.clone(), self.wake.clone());
                    std::thread::spawn(move || {
                        // Пустой секрет в PAM не отправляем.
                        let ok = if digits.is_empty() { false } else { pam::check(PAM_SERVICE, &user, &digits) };
                        pin::wipe(&mut digits);
                        let _ = tx.send(Msg::Pam(ok));
                        wake.kick();
                    });
                }
            }
            Key::Emergency => {
                // Не снимает блокировку. Номер — 112 или N9_EMERGENCY_NUMBER.
                // Первое касание только взводит (3 с), звонит второе: случайный вызов 112 недопустим.
                if now >= self.ui.emerg_armed_until {
                    self.ui.emerg_armed_until = now + EMERG_ARM_MS;
                    self.dirty = true;
                    return;
                }
                self.ui.emerg_armed_until = 0;
                std::thread::spawn(|| {
                    if let Err(e) = dbus::place_emergency() {
                        eprintln!("n9-lock: экстренный вызов: {e}");
                    }
                });
            }
            Key::Mode => {
                let next = match self.pin.entry() {
                    Entry::Pin => Entry::Password,
                    Entry::Password => Entry::Pin,
                };
                self.pin.set_entry(next);
            }
        }
        self.dirty = true;
    }

    fn on_text_input(&mut self, e: ti::Event) {
        match e {
            ti::Event::Enter { surface } => {
                let ours = self.lock_surface.as_ref().map(|ls| ls.wl_surface() == &surface).unwrap_or(false);
                self.ti_entered = ours;
                self.wipe_ti_pending();
                if let Some((_, mut s)) = self.ti_sent.take() {
                    wipe_owned(&mut s);
                }
            }
            ti::Event::Leave { .. } => {
                self.ti_entered = false;
                self.wipe_ti_pending();
                if let Some((_, mut s)) = self.ti_sent.take() {
                    wipe_owned(&mut s);
                }
            }
            ti::Event::CommitString { text } => {
                if let Some(mut old) = self.ti_pending.commit.replace(text.unwrap_or_default()) {
                    wipe_owned(&mut old);
                }
            }
            ti::Event::DeleteSurroundingText { before_length, .. } => {
                // Курсор в конце: нужен только before_length (байты).
                self.ti_pending.before = Some(before_length);
            }
            ti::Event::Done { .. } => self.ime_done(),
            _ => {}
        }
    }

    fn wipe_ti_pending(&mut self) {
        if let Some(mut c) = self.ti_pending.commit.take() {
            wipe_owned(&mut c);
        }
        self.ti_pending.before = None;
    }

    fn wipe_ime_bufs(&mut self) {
        if let Some((_, mut s)) = self.ti_sent.take() {
            wipe_owned(&mut s);
        }
        self.wipe_ti_pending();
    }

    /// Done: пароль — apply_ime (сначала before_bytes, потом text). PIN: стирание через pop.
    fn ime_done(&mut self) {
        let before = self.ti_pending.before.take().unwrap_or(0);
        let text = self.ti_pending.commit.take().unwrap_or_default();
        if before == 0 && text.is_empty() {
            return;
        }
        let now = mono_ms();
        self.last_input = now;
        let mut changed = false;
        if self.pin.entry() == Entry::Pin && before > 0 {
            for _ in 0..before {
                if !self.pin.pop(now) {
                    break;
                }
                changed = true;
            }
        }
        let before_bytes = if self.pin.entry() == Entry::Pin { 0 } else { before };
        if before_bytes > 0 || !text.is_empty() {
            changed |= self.pin.apply_ime(before_bytes, &text, now);
        }
        let mut text = text;
        wipe_owned(&mut text);
        if changed {
            self.dirty = true;
        }
    }

    /// Лист открыт: enable, purpose из ime, курсор в конце secret_str(). Закрыт: disable.
    fn sync_text(&mut self) -> bool {
        let Some(t) = self.ti.clone() else { return false };
        if !self.ti_entered {
            return false;
        }
        if !self.pin_visible() {
            if let Some((_, mut secret)) = self.ti_sent.take() {
                wipe_owned(&mut secret);
                t.disable();
                t.commit();
                return true;
            }
            return false;
        }
        let password = self.pin.entry() == Entry::Password;
        let mut secret = self.pin.secret_str();
        if matches!(&self.ti_sent, Some((was_pw, prev)) if *was_pw == password && prev == &secret) {
            wipe_owned(&mut secret);
            return false;
        }
        let p = ime::purpose(password);
        t.enable();
        t.set_content_type(wayland_hint(ime::hint_bits(p)), wayland_purpose(p));
        let n = secret.len() as i32;
        t.set_surrounding_text(secret.clone(), n, n);
        t.commit();
        if let Some((_, mut old)) = self.ti_sent.replace((password, secret)) {
            wipe_owned(&mut old);
        }
        true
    }

    fn on_msg(&mut self, m: Msg) {
        let now = mono_ms();
        match m {
            Msg::Notifs(v) => {
                self.dirty |= replace_if_changed(&mut self.ui.notifs, v);
            }
            Msg::Pam(ok) => {
                let before = self.pin.auto_len();
                self.pin.finish(ok, now);
                save_counters(&self.pin, now);
                if ok && self.pin.auto_len() != before {
                    save_pin_len(self.pin.auto_len());
                }
                if ok {
                    self.want_unlock = true; // единственное место, где разрешена разблокировка
                }
                self.last_input = now;
                self.dirty = true;
            }
            Msg::Media(np) => {
                let new = np.map(|n| MediaPlay { title: n.title, artist: n.artist, playing: n.playing });
                self.dirty |= replace_if_changed(&mut self.ui.media, new);
            }
        }
    }
}

/// Записать новое значение; true, только если оно изменилось. Периодический опрос с тем же результатом
/// не должен перерисовывать кадр (и будить экран/GPU впустую).
fn replace_if_changed<T: PartialEq>(slot: &mut T, new: T) -> bool {
    if *slot == new {
        return false;
    }
    *slot = new;
    true
}

// ---------- длина PIN ----------
// Для входа без галочки помним только число цифр верного PIN, не сам PIN.
fn pin_len_path() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::Path::new(&home).join(".local/state/n9/lock-pin-len"))
}

fn load_pin_len() -> Option<usize> {
    std::fs::read_to_string(pin_len_path()?).ok()?.trim().parse().ok()
}

fn save_pin_len(n: Option<usize>) {
    let (Some(p), Some(n)) = (pin_len_path(), n) else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Err(e) = std::fs::write(&p, format!("{n}\n")) {
        eprintln!("n9-lock: длина PIN не сохранена: {e}");
    }
}

// ---------- запуск ----------
// ---------- счётчик ошибок PIN ----------
// В tmpfs ($XDG_RUNTIME_DIR, 0700): падение клиента не обнуляет паузу. Секрета в файле нет.
fn counters_path() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(std::path::Path::new(&dir).join("n9-lock.fails"))
}

fn save_counters(pin: &PinState, now: u64) {
    let Some(p) = counters_path() else { return };
    let _ = std::fs::write(p, pin.save_counters(now));
}

fn lock_file() -> Option<std::fs::File> {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(format!("{dir}/n9-lock.lock")).ok()?;
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    (r == 0).then_some(f)
}

fn run_lock() -> ! {
    // Единственный экземпляр: если блокировка уже идёт — выходим молча.
    let Some(_guard) = lock_file() else { std::process::exit(0) };
    let user = pam::current_user().unwrap_or_else(|| {
        eprintln!("n9-lock: не определить пользователя");
        std::process::exit(2)
    });

    let conn = Connection::connect_to_env().unwrap_or_else(|e| {
        eprintln!("n9-lock: нет Wayland: {e}");
        std::process::exit(2)
    });
    let (globals, mut eq) = registry_queue_init::<App>(&conn).unwrap_or_else(|_| std::process::exit(2));
    let qh = eq.handle();
    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm");
    let lock_state = SessionLockState::new(&globals, &qh);
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let ti_mgr: Option<tim::ZwpTextInputManagerV3> = globals.bind(&qh, 1..=1, ()).ok();
    let abgr = shm.formats().contains(&wl_shm::Format::Abgr8888);

    let (tx, rx) = mpsc::channel::<Msg>();
    let wake = Wake::new();
    let wake_fd = wake.0;
    // Только предвыделение пула; размер кадра берётся из configure/wl_output/fractional-scale.
    let pool = SlotPool::new((n9_gfx::panel::PANEL_W * n9_gfx::panel::PANEL_H * 4) as usize, &shm).expect("пул shm");
    let mut gfx = Gfx::new_light().unwrap_or_else(|e| {
        eprintln!("n9-lock: шрифты: {e}");
        std::process::exit(2)
    });
    // GPU-путь: любая ошибка -> лог и shm (экран блокировки обязан нарисоваться).
    let gpu = if gpu_wanted() {
        let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
        match GpuWin::new(dpy, &mut gfx) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("n9-lock: backend shm (GPU недоступен: {e})");
                None
            }
        }
    } else {
        eprintln!("n9-lock: backend cpu (N9_GPU=0)");
        None
    };
    let env_scale = std::env::var("N9_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.75);

    let mut app = App {
        registry: RegistryState::new(&globals),
        seat: SeatState::new(&globals, &qh),
        output: OutputState::new(&globals, &qh),
        shm,
        compositor,
        lock_state,
        lock: None,
        lock_surface: None,
        viewport: None,
        pool,
        gfx,
        out: Presenter::new(gpu),
        abgr,
        scale: env_scale,
        lw: 393,
        lh: 816,
        configured: false,
        locked: false,
        dirty: true,
        frame_pending: None,
        want_unlock: false,
        ui: Ui::new(),
        pin: {
            let mut p = PinState::new();
            p.set_auto_len(load_pin_len());
            if let Some(t) = counters_path().and_then(|f| std::fs::read_to_string(f).ok()) {
                p.restore_counters(&t, mono_ms());
            }
            p
        },
        touch: None,
        pointer: None,
        keyboard: None,
        ptr_btn: None,
        press: None,
        anim: None,
        last_input: mono_ms(),
        user,
        tx: tx.clone(),
        wake: wake.clone(),
        qh: qh.clone(),
        ti_mgr,
        ti: None,
        ti_entered: false,
        ti_sent: None,
        ti_pending: TiPending::default(),
    };
    apply_lock_status(&mut app.ui, true);
    app.ui.torch_on = read_torch_on();

    // Узнать выходы, затем запросить блокировку и СРАЗУ создать lock-поверхность (compositor шлёт `locked`
    // только когда выходы закрыты поверхностью с буфером).
    let _ = eq.roundtrip(&mut app);
    let lock = app.lock_state.lock(&qh).unwrap_or_else(|_| {
        eprintln!("n9-lock: композитор не поддерживает ext-session-lock-v1");
        std::process::exit(2)
    });
    let Some(output) = app.output.outputs().next() else {
        eprintln!("n9-lock: нет выходов");
        std::process::exit(2)
    };
    let surface = app.compositor.create_surface(&qh);
    if let (Some(v), Some(m)) = (&viewporter, &fsmgr) {
        m.get_fractional_scale(&surface, &qh, ());
        app.viewport = Some(v.get_viewport(&surface, &qh, ()));
    }
    let ls = lock.create_lock_surface(surface, &output, &qh);
    app.lock = Some(lock);
    app.lock_surface = Some(ls);

    // Уведомления — отдельный поток (n9-notifyd может отсутствовать).
    {
        let (tx, wake) = (tx.clone(), wake.clone());
        std::thread::spawn(move || {
            dbus::watch_notifications(|v| {
                let _ = tx.send(Msg::Notifs(v));
                wake.kick();
            })
        });
    }
    {
        let (tx, wake) = (tx.clone(), wake.clone());
        std::thread::spawn(move || {
            dbus::watch_media(move |np| {
                let _ = tx.send(Msg::Media(np));
                wake.kick();
            })
        });
    }

    loop {
        let _ = eq.flush();
        if eq.dispatch_pending(&mut app).is_err() {
            std::process::exit(2); // без unlock!
        }
        while let Ok(m) = rx.try_recv() {
            app.on_msg(m);
        }
        let now = mono_ms();
        app.tick(now);
        if app.sync_text() {
            let _ = eq.flush();
        }

        if app.want_unlock {
            app.wipe_ime_bufs();
            if let Some(l) = app.lock.take() {
                l.unlock();
                let _ = eq.roundtrip(&mut app);
                dbus::set_locked_hint(false);
                std::process::exit(0);
            }
        }
        if let Some(t) = app.frame_pending {
            if now.saturating_sub(t) > 250 {
                app.frame_pending = None; // страховка: колбэк кадра не пришёл
            }
        }
        if app.out.watchdog(now, app.locked) {
            app.frame_pending = None;
            app.dirty = true;
        }
        if app.configured && app.dirty && app.frame_pending.is_none() {
            app.draw(now);
            let _ = eq.flush();
        }

        // Сколько спать: анимации — 16 мс, отсчёт паузы — до целой секунды, иначе до следующей минуты.
        let mut timeout: i64 = {
            let tm = Tm::now();
            ((60 - tm.sec as i64) * 1000).max(200)
        };
        if app.anim.is_some() || app.pin.shake_active(now) || app.press.is_some() && app.ui.open > 0.0 && app.ui.open < 1.0 {
            timeout = 16;
        } else if app.pin.blocked(now) && app.pin_visible() {
            timeout = timeout.min(500);
        }
        if app.pin_visible() && app.anim.is_none() {
            let left = (IDLE_CLOSE_MS as i64 - now.saturating_sub(app.last_input) as i64).max(50);
            timeout = timeout.min(left);
        }
        if app.dirty && app.frame_pending.is_some() {
            timeout = timeout.min(16);
        }
        if let Some(t) = app.pin.auto_deadline(now).filter(|_| app.pin_visible()) {
            timeout = timeout.min(t.saturating_sub(now) as i64 + 1);
        }
        if app.ui.emerg_armed_until > now {
            timeout = timeout.min((app.ui.emerg_armed_until - now) as i64 + 1);
        }
        if let Some(left) = app.out.watchdog_left(now, app.locked) {
            timeout = timeout.min(left as i64);
        }

        let Some(guard) = eq.prepare_read() else { continue };
        let mut fds = [
            libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: wake_fd, events: libc::POLLIN, revents: 0 },
        ];
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout as i32) };
        if r > 0 && fds[0].revents & libc::POLLIN != 0 {
            if guard.read().is_err() {
                std::process::exit(2);
            }
        } else {
            drop(guard);
        }
        if fds[1].revents & libc::POLLIN != 0 {
            wake.drain();
        }
        if fds[0].revents & (libc::POLLERR | libc::POLLHUP) != 0 {
            std::process::exit(2);
        }
    }
}

/// Сколько демон ждёт `locked` от клиента, прежде чем объявить юнит готовым всё равно (сессия не должна зависнуть).
const READY_TIMEOUT: Duration = Duration::from_secs(8);
/// Сколько подряд аварийных клиентов терпим, потом выходим кодом 1: systemd поднимет демон заново
/// (свежее окружение + начальная блокировка), а не оставит сессию без замка.
const MAX_CRASHES: u32 = 5;

/// Что делать демону после завершения клиента блокировки.
#[derive(Debug, PartialEq, Eq)]
enum AfterExit {
    /// Штатный выход (верный PIN).
    Done,
    /// Поднять клиента снова.
    Respawn,
    /// Слишком много аварий: завершить демон с ошибкой (рестарт юнита = новая блокировка).
    GiveUp,
}

fn after_exit(code: Option<i32>, crashes: &mut u32) -> AfterExit {
    if code == Some(0) {
        *crashes = 0;
        return AfterExit::Done;
    }
    *crashes += 1;
    if *crashes <= MAX_CRASHES {
        AfterExit::Respawn
    } else {
        AfterExit::GiveUp
    }
}

fn run_daemon(initial_lock: bool) -> ! {
    enum Ev {
        Lock,
        Locked,
        ReadyTimeout,
        Exited(Option<i32>),
    }
    let (tx, rx) = mpsc::channel::<Ev>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || loop {
            let t2 = tx.clone();
            if let Err(e) = dbus::watch_lock(move || {
                let _ = t2.send(Ev::Lock);
            }) {
                eprintln!("n9-lock: logind: {e}");
            }
            std::thread::sleep(Duration::from_secs(5)); // шина пропала — повторить
        });
    }
    {
        // Засыпание: logind PrepareForSleep(true). Кнопку питания уже запирает n9-powerd через Session.Lock.
        let tx = tx.clone();
        std::thread::spawn(move || {
            dbus::watch_prepare_for_sleep(move |start| {
                if dbus::should_lock_on_prepare(start) {
                    let _ = tx.send(Ev::Lock);
                }
            });
        });
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| "n9-lock".into());
    let mut running = false;
    let mut crashes = 0u32;
    let mut ready_sent = false;
    let spawn = |tx: &mpsc::Sender<Ev>| {
        use std::os::unix::process::CommandExt;
        // Труба «клиент -> демон»: клиент пишет байт в fd 3, когда композитор подтвердил `locked`.
        let pipe = notify::ready_pipe().ok();
        let mut cmd = std::process::Command::new(&exe);
        if let Some((_, wr)) = &pipe {
            let wfd = wr.as_raw_fd();
            cmd.env(notify::READY_FD_ENV, "3");
            unsafe {
                cmd.pre_exec(move || {
                    // dup2 даёт fd 3 без CLOEXEC; исходный закроется при exec (у него CLOEXEC).
                    if wfd == 3 {
                        let fl = libc::fcntl(3, libc::F_GETFD);
                        libc::fcntl(3, libc::F_SETFD, fl & !libc::FD_CLOEXEC);
                    } else if libc::dup2(wfd, 3) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        match cmd.spawn() {
            Ok(mut ch) => {
                if let Some((rd, wr)) = pipe {
                    drop(wr); // у демона пишущего конца быть не должно, иначе EOF не придёт
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        if notify::wait_locked(&rd) {
                            let _ = tx.send(Ev::Locked);
                        }
                    });
                }
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let code = ch.wait().ok().and_then(|s| s.code());
                    let _ = tx.send(Ev::Exited(code));
                });
                true
            }
            Err(e) => {
                eprintln!("n9-lock: запуск: {e}");
                false
            }
        }
    };
    if initial_lock {
        running = spawn(&tx);
        let tx = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(READY_TIMEOUT);
            let _ = tx.send(Ev::ReadyTimeout);
        });
    } else {
        notify::sd_notify("READY=1\nSTATUS=ожидание блокировки");
        ready_sent = true;
    }
    while let Ok(ev) = rx.recv() {
        match ev {
            Ev::Lock => {
                if !running {
                    running = spawn(&tx);
                }
            }
            Ev::Locked => {
                if !ready_sent {
                    ready_sent = true;
                    notify::sd_notify("READY=1\nSTATUS=сессия заблокирована");
                }
            }
            Ev::ReadyTimeout => {
                if !ready_sent {
                    ready_sent = true;
                    eprintln!("n9-lock: композитор не подтвердил блокировку за {} с; сообщаю готовность, повторы идут", READY_TIMEOUT.as_secs());
                    notify::sd_notify("READY=1\nSTATUS=блокировка не подтверждена");
                }
            }
            Ev::Exited(code) => {
                running = false;
                match after_exit(code, &mut crashes) {
                    AfterExit::Done => {}
                    AfterExit::Respawn => {
                        // Авария/отказ: сессия по протоколу остаётся заблокированной. Пробуем поднять экран заново
                        // (новый клиент может перехватить «осиротевшую» блокировку), но не бесконечно.
                        eprintln!("n9-lock: клиент завершился с кодом {code:?} (подряд {crashes})");
                        std::thread::sleep(Duration::from_secs(1));
                        running = spawn(&tx);
                    }
                    AfterExit::GiveUp => {
                        // Композитора, скорее всего, уже нет (или он новый). Выход с ошибкой => Restart=on-failure
                        // => свежий демон с актуальным WAYLAND_DISPLAY и начальной блокировкой.
                        eprintln!("n9-lock: клиент падает ({crashes} подряд), демон перезапускается");
                        std::process::exit(1);
                    }
                }
            }
        }
    }
    std::process::exit(1)
}

/// CPU-кадр в буфер shm (ABGR8888 как есть; для ARGB8888 меняем каналы местами).
fn draw_cpu(ui: &mut Ui, gfx: &mut Gfx, buf: &mut [u8], pw: u32, ph: u32, s: f32, lw: f32, lh: f32, pin: &PinState, now: u64, abgr: bool) {
    {
        let mut c = Canvas::new(buf, pw, ph, s, gfx);
        ui.draw(&mut c, lw, lh, pin, now);
    }
    if !abgr {
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
    }
}

// ---------- отладочный кадр ----------
/// N9_DUMP=файл.png N9_VIEW=clock|pin|wrong|lockout [N9_TIME=HH:MM] [N9_NOTIFS=0] [N9_PIN_LEN=3]
fn dump(path: &str) {
    let (pw, ph, s, lw, lh) = n9_gfx::panel::dump_geometry();
    let view = std::env::var("N9_VIEW").unwrap_or_else(|_| "clock".into());
    let mut ui = Ui::new();
    apply_lock_status(&mut ui, false);
    if let Ok(t) = std::env::var("N9_TIME") {
        if let Some((h, m)) = t.split_once(':') {
            ui.tm.hour = h.parse().unwrap_or(10);
            ui.tm.min = m.parse().unwrap_or(9);
        }
    }
    if std::env::var("N9_NOTIFS").map(|v| v != "0").unwrap_or(true) {
        ui.notifs = vec![
            Card { app: "Календарь".into(), summary: "Встреча с командой в 11:00".into(), private: false },
            Card { app: "n9-sms".into(), summary: String::new(), private: true },
            Card { app: "Загрузки".into(), summary: "Обновление системы готово к установке".into(), private: false },
            Card { app: "Погода".into(), summary: "Дождь после обеда".into(), private: false },
        ];
    }
    let mut pin = PinState::new();
    let now = 100_000u64;
    let mut at = now;
    let n_in: usize = std::env::var("N9_PIN_LEN").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    match view.as_str() {
        "media" => {
            ui.media = Some(MediaPlay { title: "Ночная дорога".into(), artist: "Северный ветер".into(), playing: true });
        }
        "password" => {
            ui.open = 1.0;
            pin.set_entry(Entry::Password);
            for ch in ['п', 'а', 'р'] {
                pin.push_char(ch, now);
            }
        }
        "pin" | "wrong" | "lockout" => {
            ui.open = 1.0;
            if view == "pin" {
                for _ in 0..n_in {
                    pin.push(1, now);
                }
                ui.pressed = Some(Key::Digit(5));
            } else {
                for _ in 0..4 {
                    pin.push(1, now);
                }
                pin.submit(now);
                if view == "wrong" {
                    pin.finish(false, now);
                    // Пик тряски: k = 1/12, sin(2π·3·k) = 1.
                    at = now + pin::SHAKE_MS / 12;
                } else {
                    for i in 0..5 {
                        for _ in 0..4 {
                            pin.push(1, now + i * 10);
                        }
                        pin.submit(now + i * 10);
                        pin.finish(false, now + i * 10);
                    }
                    at = now + 5_000;
                }
            }
        }
        _ => {}
    }
    let mut gfx = Gfx::new_light().expect("шрифты");
    let mut pm = tiny_skia::Pixmap::new(pw, ph).unwrap();
    // GPU только по явному N9_GPU=1 (на ПК -- программный Mesa, видеокарту ПК не занимаем).
    let mut done = false;
    if gpu_explicit() {
        match GpuOff::new(pw, ph, &mut gfx) {
            Ok(mut off) => {
                eprintln!("n9-lock dump: gpu ({})", off.renderer());
                let r = off.frame(pw, ph, s, &mut gfx, |c| ui.draw(c, lw as f32, lh as f32, &pin, at), pm.data_mut());
                match r {
                    Ok(()) => done = true,
                    Err(e) => eprintln!("n9-lock dump: GPU-кадр не удался ({e}); cpu"),
                }
            }
            Err(e) => eprintln!("n9-lock dump: GPU недоступен ({e}); cpu"),
        }
    }
    if !done {
        let mut c = Canvas::new(pm.data_mut(), pw, ph, s, &mut gfx);
        ui.draw(&mut c, lw as f32, lh as f32, &pin, at);
    }
    pm.save_png(path).expect("png");
}

fn main() {
    if let Ok(p) = std::env::var("N9_DUMP") {
        return dump(&p);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--daemon") {
        run_daemon(!args.iter().any(|a| a == "--no-initial-lock"));
    }
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("n9-lock [--daemon [--no-initial-lock]]\n  без флагов — заблокировать сейчас\n  N9_DUMP=кадр.png N9_VIEW=clock|pin|wrong|lockout — кадр без Wayland");
        return;
    }
    run_lock();
}

// ---------- обработчики sctk ----------
impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.locked = true;
        notify::signal_locked_from_env();
        std::thread::spawn(|| dbus::set_locked_hint(true));
    }
    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        // Отказ (уже есть блокировка) или композитор завершил её сам. НЕ unlock, просто выходим.
        std::process::exit(if self.locked { 4 } else { 3 });
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLockSurface, c: SessionLockSurfaceConfigure, _: u32) {
        if c.new_size.0 > 0 && c.new_size.1 > 0 {
            self.lw = c.new_size.0;
            self.lh = c.new_size.1;
        }
        self.configured = true;
        self.dirty = true;
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        if self.viewport.is_none() {
            self.scale = f.max(1) as f64;
            self.dirty = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = None;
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

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        let now = mono_ms();
        self.last_input = now;
        if event.keysym == Keysym::Return || event.keysym == Keysym::KP_Enter {
            self.key(Key::Ok, now);
            return;
        }
        if event.keysym == Keysym::BackSpace {
            self.key(Key::Back, now);
            return;
        }
        // Escape блокировку не снимает. Символы в лог не пишем.
        if event.keysym == Keysym::Escape {
            return;
        }
        if let Some(s) = event.utf8.as_deref() {
            if self.pin.entry() == Entry::Password {
                for ch in s.chars() {
                    if ch.is_control() {
                        continue;
                    }
                    // Буква не должна потеряться: push_char, иначе apply_ime.
                    if !self.pin.push_char(ch, now) {
                        let unit = ch.to_string();
                        let _ = self.pin.apply_ime(0, &unit, now);
                    }
                }
            } else {
                for ch in s.chars() {
                    if ch.is_ascii_digit() {
                        self.pin.push(ch as u8 - b'0', now);
                    }
                }
            }
            self.dirty = true;
        }
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: smithay_client_toolkit::seat::keyboard::Modifiers, _: u32) {}
}

impl TouchHandler for App {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, surf: wl_surface::WlSurface, id: i32, pos: (f64, f64)) {
        let ours = self.lock_surface.as_ref().map(|ls| ls.wl_surface() == &surf).unwrap_or(false);
        if !ours {
            return;
        }
        if id == 0 || self.press.is_none() {
            self.down(pos.0 as f32, pos.1 as f32);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: i32) {
        self.up();
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: i32, pos: (f64, f64)) {
        self.motion(pos.0 as f32, pos.1 as f32);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.press = None;
        self.ui.pressed = None;
        let open = if self.pin_visible() { 1.0 } else { 0.0 };
        self.animate_to(open, mono_ms());
    }
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            let ours = self.lock_surface.as_ref().map(|ls| ls.wl_surface() == &e.surface).unwrap_or(false);
            match e.kind {
                // Левая и правая — один hit. Колесо ниже не трогает PIN.
                PointerEventKind::Press { button, .. } if ours && self.ptr_btn.is_none() && (button == BTN_LEFT || button == BTN_RIGHT) => {
                    self.ptr_btn = Some(button);
                    self.down(x, y);
                }
                PointerEventKind::Release { button, .. } if self.ptr_btn == Some(button) => {
                    self.ptr_btn = None;
                    self.up();
                }
                PointerEventKind::Motion { .. } if self.press.is_some() && (ours || self.ptr_btn.is_some()) => self.motion(x, y),
                PointerEventKind::Axis { .. } => {}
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
    fn event(_: &mut Self, _: &tim::ZwpTextInputManagerV3, _: tim::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ti::ZwpTextInputV3, ()> for App {
    fn event(app: &mut Self, _: &ti::ZwpTextInputV3, e: ti::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        app.on_text_input(e);
    }
}
delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_touch!(App);
delegate_pointer!(App);
delegate_keyboard!(App);
delegate_session_lock!(App);
delegate_registry!(App);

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

fn wipe_owned(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    pin::wipe(&mut bytes);
}

/// Биты ime::hint_bits → ContentHint. Пароль: скрытый ввод.
fn wayland_hint(bits: u32) -> ti::ContentHint {
    let hidden = if bits & ime::HINT_HIDDEN_TEXT != 0 { ti::ContentHint::HiddenText } else { ti::ContentHint::None };
    let sensitive = if bits & ime::HINT_SENSITIVE_DATA != 0 { ti::ContentHint::SensitiveData } else { ti::ContentHint::None };
    hidden | sensitive
}

fn wayland_purpose(p: ime::Purpose) -> ti::ContentPurpose {
    match p {
        ime::Purpose::Password => ti::ContentPurpose::Password,
        ime::Purpose::Digits => ti::ContentPurpose::Digits,
    }
}

fn write_torch(on: bool) {
    let v = if on { "128" } else { "0" };
    let _ = std::fs::write(TORCH_NODE, v);
}

fn read_torch_on() -> bool {
    std::fs::read_to_string(TORCH_NODE).ok().and_then(|s| s.trim().parse::<i32>().ok()).map(|n| n > 0).unwrap_or(false)
}

/// Первая найденная команда: n9-camera, иначе gtk-launch plasma-camera, иначе kamoso.
/// setsid -f, потоки в null. Нет бинаря — одна строка в stderr, без паники.
fn launch_camera() {
    std::thread::spawn(|| {
        let argv: &[&str] = if bin_in_path("n9-camera") {
            &["n9-camera"]
        } else if bin_in_path("gtk-launch") {
            &["gtk-launch", "org.kde.plasma.camera"]
        } else if bin_in_path("kamoso") {
            &["kamoso"]
        } else {
            camera_fail("нет n9-camera, gtk-launch и kamoso");
            return;
        };
        let mut cmd = std::process::Command::new("setsid");
        cmd.arg("-f").args(argv);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::null());
        cmd.stderr(std::process::Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                let _ = child.wait();
            }
            Err(e) => camera_fail(&e.to_string()),
        }
    });
}

fn bin_in_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

fn camera_fail(msg: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let msg = msg.to_string();
    ONCE.call_once(move || eprintln!("n9-lock: камера: {msg}"));
}

/// Полоски статуса. Env важнее sysfs. Тип сети без N9_LOCK_RAT не выдумываем. mmcli не зовём.
fn apply_lock_status(ui: &mut Ui, read_sysfs: bool) {
    let bat_env = std::env::var("N9_LOCK_BATTERY").ok().and_then(|v| v.trim().parse::<i32>().ok());
    let chg_env = std::env::var("N9_LOCK_CHARGING").ok().map(|v| v.trim() == "1");
    if read_sysfs && (bat_env.is_none() || chg_env.is_none()) {
        let (pct, chg) = read_battery_sysfs();
        if bat_env.is_none() {
            ui.battery_pct = pct;
        }
        if chg_env.is_none() {
            ui.charging = chg;
        }
    } else if bat_env.is_none() {
        ui.battery_pct = -1;
    }
    if let Some(n) = bat_env {
        ui.battery_pct = n;
    }
    if let Some(c) = chg_env {
        ui.charging = c;
    }
    if let Ok(v) = std::env::var("N9_LOCK_RAT") {
        ui.rat_label = v.trim().to_string();
    }
    if let Ok(v) = std::env::var("N9_LOCK_SIGNAL") {
        if let Ok(n) = v.trim().parse::<u8>() {
            ui.signal = n;
        }
    }
    match std::env::var("N9_LOCK_WIFI") {
        Ok(v) => {
            ui.wifi_on = true;
            ui.wifi_bars = v.trim().parse::<u8>().unwrap_or(0).min(4);
        }
        Err(_) => ui.wifi_on = false,
    }
}

/// Один проход по /sys/class/power_supply: capacity и status. Нет файла — (-1, false).
fn read_battery_sysfs() -> (i32, bool) {
    let Ok(rd) = std::fs::read_dir("/sys/class/power_supply") else {
        return (-1, false);
    };
    let mut fallback = None;
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(cap_txt) = std::fs::read_to_string(p.join("capacity")) else { continue };
        let Some(cap) = cap_txt.trim().parse::<i32>().ok() else { continue };
        let status = std::fs::read_to_string(p.join("status")).unwrap_or_default();
        let charging = status.trim() == "Charging";
        let typ = std::fs::read_to_string(p.join("type")).unwrap_or_default();
        if typ.trim().eq_ignore_ascii_case("Battery") {
            return (cap, charging);
        }
        if fallback.is_none() {
            fallback = Some((cap, charging));
        }
    }
    fallback.unwrap_or((-1, false))
}

#[cfg(test)]
mod daemon_tests {
    use super::*;

    #[test]
    fn unchanged_poll_does_not_dirty() {
        let mut v = vec![1, 2];
        assert!(!replace_if_changed(&mut v, vec![1, 2]));
        assert!(replace_if_changed(&mut v, vec![1]));
        assert_eq!(v, vec![1]);
        let mut m: Option<u8> = None;
        assert!(!replace_if_changed(&mut m, None));
        assert!(replace_if_changed(&mut m, Some(3)));
    }

    #[test]
    fn clean_exit_resets_crashes() {
        let mut c = 3;
        assert_eq!(after_exit(Some(0), &mut c), AfterExit::Done);
        assert_eq!(c, 0);
    }

    #[test]
    fn crashes_respawn_then_give_up() {
        let mut c = 0;
        for i in 1..=MAX_CRASHES {
            assert_eq!(after_exit(Some(2), &mut c), AfterExit::Respawn, "{i}");
        }
        assert_eq!(after_exit(None, &mut c), AfterExit::GiveUp);
    }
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
