//! Каркас приложения: трейт App, контекст Ctx, настройки и запуск.

use crate::canvas::Canvas;
use crate::event::Event;
use std::os::fd::RawFd;
use std::sync::Arc;

/// Монотонное время, мс (CLOCK_MONOTONIC — та же шкала, что у меток времени ввода Wayland).
pub fn now_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
}

struct WakerFd(RawFd);
impl Drop for WakerFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

/// Будильник цикла событий: можно клонировать и звать из других потоков (D-Bus, таймеры).
/// Цикл просыпается и отдаёт приложению Event::Wake; данные передавайте обычным mpsc-каналом.
#[derive(Clone)]
pub struct Waker(Arc<WakerFd>);

impl Waker {
    pub fn new() -> Waker {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        Waker(Arc::new(WakerFd(fd)))
    }
    pub fn wake(&self) {
        let v: u64 = 1;
        unsafe { libc::write(self.0 .0, &v as *const u64 as *const _, 8) };
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.0 .0
    }
    pub(crate) fn drain(&self) -> bool {
        let mut v: u64 = 0;
        unsafe { libc::read(self.0 .0, &mut v as *mut u64 as *mut _, 8) == 8 }
    }
}

impl Default for Waker {
    fn default() -> Self {
        Self::new()
    }
}

/// Контекст, который цикл даёт приложению и виджетам.
pub struct Ctx {
    /// Логический размер окна, dp.
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    /// Время кадра, мс (монотонное).
    pub now: u64,
    pub(crate) dirty: bool,
    pub(crate) anim: bool,
    pub(crate) quit: bool,
    pub(crate) timers: Vec<(u64, u32)>,
    pub(crate) fds: Vec<(RawFd, u32)>,
    pub(crate) text_want: Option<bool>,
    pub(crate) text_state: bool,
    pub(crate) cursor_rect: Option<(i32, i32, i32, i32)>,
    pub(crate) title: Option<String>,
    waker: Waker,
}

impl Ctx {
    pub fn new(w: f32, h: f32, scale: f32) -> Ctx {
        Ctx {
            w,
            h,
            scale,
            now: now_ms(),
            dirty: true,
            anim: false,
            quit: false,
            timers: Vec::new(),
            fds: Vec::new(),
            text_want: None,
            text_state: false,
            cursor_rect: None,
            title: None,
            waker: Waker::new(),
        }
    }
    /// Перерисовать (кадр будет по ближайшему frame-callback).
    pub fn redraw(&mut self) {
        self.dirty = true;
    }
    /// Просить следующий кадр с Event::Tick (анимация идёт). Звать из draw/event, пока анимация активна.
    pub fn animate(&mut self) {
        self.anim = true;
        self.dirty = true;
    }
    pub fn animating(&self) -> bool {
        self.anim
    }
    pub fn quit(&mut self) {
        self.quit = true;
    }
    /// Одноразовый таймер: через ms придёт Event::Timer(id). Повторный вызов с тем же id переустанавливает.
    pub fn set_timer(&mut self, id: u32, ms: u64) {
        self.timers.retain(|t| t.1 != id);
        self.timers.push((self.now_real() + ms, id));
    }
    pub fn cancel_timer(&mut self, id: u32) {
        self.timers.retain(|t| t.1 != id);
    }
    fn now_real(&self) -> u64 {
        // в Harness время виртуальное, и в now лежит оно же
        self.now
    }
    /// Следить за fd: когда он станет читаемым, придёт Event::Fd(id). fd остаётся у вызывающего.
    pub fn watch_fd(&mut self, fd: RawFd, id: u32) {
        self.fds.push((fd, id));
    }
    pub fn unwatch_fd(&mut self, id: u32) {
        self.fds.retain(|f| f.1 != id);
    }
    /// Будильник для потоков.
    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }
    /// Включить/выключить экранную клавиатуру (zwp_text_input_v3).
    pub fn text_input(&mut self, enable: bool) {
        self.text_want = Some(enable);
    }
    /// Прямоугольник курсора (dp) — чтобы композитор не закрыл поле клавиатурой.
    pub fn set_cursor_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.cursor_rect = Some((x as i32, y as i32, w.ceil() as i32, h.ceil() as i32));
    }
    pub fn set_title(&mut self, t: &str) {
        self.title = Some(t.to_string());
    }
}

pub trait App {
    /// Один раз после создания окна: таймеры, fd, Waker.
    fn init(&mut self, _ctx: &mut Ctx) {}
    /// Нарисовать кадр. Буфер содержит мусор прошлого кадра — закрасьте всё (c.clear / c.rect).
    fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx);
    /// Событие. Вернуть true, если нужна перерисовка (виджеты сами зовут ctx.redraw()).
    fn event(&mut self, e: Event, ctx: &mut Ctx) -> bool;
}

impl App for Box<dyn App> {
    fn init(&mut self, ctx: &mut Ctx) {
        (**self).init(ctx)
    }
    fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx) {
        (**self).draw(c, ctx)
    }
    fn event(&mut self, e: Event, ctx: &mut Ctx) -> bool {
        (**self).event(e, ctx)
    }
}

pub struct Config {
    pub title: String,
    pub app_id: String,
    /// Желаемый размер окна, dp (None — по композитору).
    pub size: Option<(u32, u32)>,
    pub maximized: bool,
    pub fullscreen: bool,
}

impl Config {
    pub fn new(app_id: &str, title: &str) -> Config {
        Config { title: title.into(), app_id: app_id.into(), size: None, maximized: true, fullscreen: false }
    }
}

/// Запуск. Если задана N9_DUMP=файл.png — рисует один кадр без Wayland и выходит (см. dump).
/// Иначе открывает окно xdg и крутит цикл до закрытия/ctx.quit().
pub fn run(app: impl App + 'static, cfg: Config) -> Result<(), String> {
    let app: Box<dyn App> = Box::new(app);
    if let Ok(p) = std::env::var("N9_DUMP") {
        return crate::dump::dump_env(app, &p);
    }
    crate::wl::run(app, cfg)
}
