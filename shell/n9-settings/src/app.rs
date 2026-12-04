//! Окно настроек: xdg_toplevel, дробный масштаб, text-input-v3, poll без busy-loop.
use crate::home::HomePage;
use crate::instance::Instance;
use crate::nav::{self, Effect, Nav, Screen};
use crate::theme;
use crate::widgets::{back_hit, Canvas, HEADER_H};
use n9_gfx::gesture::Scroll;
use n9_gfx::present::{buffer_px, GpuWin};
use n9_gfx::{Canvas as GCanvas, Gfx, Rect};
use crate::{page_about, page_apps, page_battery, page_bt, page_display, page_network, page_notify, page_sound, page_storage, page_time, page_wall};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_shm, delegate_touch,
    delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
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
use std::time::Instant;
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, Dispatch, QueueHandle,
};
use std::time::Duration;
use wayland_protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as fsm, wp_fractional_scale_v1 as fs},
    text_input::zv3::client::{zwp_text_input_manager_v3 as tim, zwp_text_input_v3 as ti},
    viewporter::client::{wp_viewport, wp_viewporter},
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1;

pub struct SettingsApp {
    pub nav: Nav,
    pub home: HomePage,
    pub network: page_network::NetworkPage,
    pub bt: page_bt::BtPage,
    pub display: page_display::DisplayPage,
    pub sound: page_sound::SoundPage,
    pub battery: page_battery::BatteryPage,
    pub storage: page_storage::StoragePage,
    pub apps: page_apps::AppsPage,
    pub time: page_time::TimePage,
    pub about: page_about::AboutPage,
    pub notify: page_notify::NotifyPage,
    pub wall: page_wall::WallPage,
    pub max_scroll: f32,
    /// Драйвер прокрутки: резинка, инерция, пружина. Истина в покое — nav.scroll().
    pub sc: Scroll,
    /// Растяжение за краем (dp): >0 за концом, <0 перед началом. Рисуется поверх nav.scroll().
    pub over: f32,
    pub dragging_slider: bool,
    /// content-y удержанного ряда. None — палец не на ряде.
    pub row_press: Option<f32>,
    /// Прямоугольник поля в логических координатах поверхности (x, y, w, h).
    pub ime_rect: (i32, i32, i32, i32),
}

macro_rules! pages_mut {
    ($self:ident, $screen:expr, |$p:ident| $body:expr) => {
        match $screen {
            Screen::Home => None,
            Screen::Network => {
                let $p = &mut $self.network;
                Some($body)
            }
            Screen::Bluetooth => {
                let $p = &mut $self.bt;
                Some($body)
            }
            Screen::Display => {
                let $p = &mut $self.display;
                Some($body)
            }
            Screen::Sound => {
                let $p = &mut $self.sound;
                Some($body)
            }
            Screen::Battery => {
                let $p = &mut $self.battery;
                Some($body)
            }
            Screen::Storage => {
                let $p = &mut $self.storage;
                Some($body)
            }
            Screen::Apps => {
                let $p = &mut $self.apps;
                Some($body)
            }
            Screen::DateTime => {
                let $p = &mut $self.time;
                Some($body)
            }
            Screen::About => {
                let $p = &mut $self.about;
                Some($body)
            }
            Screen::Notifications => {
                let $p = &mut $self.notify;
                Some($body)
            }
            Screen::Wallpaper => {
                let $p = &mut $self.wall;
                Some($body)
            }
        }
    };
}

macro_rules! pages_ref {
    ($self:ident, $screen:expr, |$p:ident| $body:expr) => {
        match $screen {
            Screen::Home => None,
            Screen::Network => {
                let $p = &$self.network;
                Some($body)
            }
            Screen::Bluetooth => {
                let $p = &$self.bt;
                Some($body)
            }
            Screen::Display => {
                let $p = &$self.display;
                Some($body)
            }
            Screen::Sound => {
                let $p = &$self.sound;
                Some($body)
            }
            Screen::Battery => {
                let $p = &$self.battery;
                Some($body)
            }
            Screen::Storage => {
                let $p = &$self.storage;
                Some($body)
            }
            Screen::Apps => {
                let $p = &$self.apps;
                Some($body)
            }
            Screen::DateTime => {
                let $p = &$self.time;
                Some($body)
            }
            Screen::About => {
                let $p = &$self.about;
                Some($body)
            }
            Screen::Notifications => {
                let $p = &$self.notify;
                Some($body)
            }
            Screen::Wallpaper => {
                let $p = &$self.wall;
                Some($body)
            }
        }
    };
}

/// `--page имя` / `--page=имя` в аргументах (network, bt, sound, display, battery, ...).
pub fn page_arg() -> Option<String> {
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if let Some(v) = a.strip_prefix("--page=") {
            return Some(v.to_string());
        }
        if a == "--page" {
            return it.next();
        }
    }
    None
}

/// `--page` или `N9_PAGE`. Пусто, если страницу не просили.
pub fn requested_page() -> String {
    page_arg().or_else(|| std::env::var("N9_PAGE").ok()).unwrap_or_default()
}

impl SettingsApp {
    pub fn new_demo() -> Self {
        let mut s = Self {
            nav: Nav::new(),
            home: HomePage::demo(),
            network: page_network::NetworkPage::demo(),
            bt: page_bt::BtPage::demo(),
            display: page_display::DisplayPage::demo(),
            sound: page_sound::SoundPage::demo(),
            battery: page_battery::BatteryPage::demo(),
            storage: page_storage::StoragePage::demo(),
            apps: page_apps::AppsPage::demo(),
            time: page_time::TimePage::demo(),
            about: page_about::AboutPage::demo(),
            notify: page_notify::NotifyPage::demo(),
            wall: page_wall::WallPage::demo(),
            max_scroll: 0.0,
            sc: Scroll::new(0.0),
            over: 0.0,
            dragging_slider: false,
            row_press: None,
            ime_rect: (16, 84, 360, 48),
        };
        s.sync_home();
        s
    }

    pub fn new_live() -> Self {
        if std::env::var("N9_DEMO").ok().as_deref() == Some("1") {
            return Self::new_demo();
        }
        let mut s = Self {
            nav: Nav::new(),
            home: HomePage::demo(),
            network: page_network::NetworkPage::live(),
            bt: page_bt::BtPage::live(),
            display: page_display::DisplayPage::live(),
            sound: page_sound::SoundPage::live(),
            battery: page_battery::BatteryPage::live(),
            storage: page_storage::StoragePage::live(),
            apps: page_apps::AppsPage::live(),
            time: page_time::TimePage::live(),
            about: page_about::AboutPage::live(),
            notify: page_notify::NotifyPage::live(),
            wall: page_wall::WallPage::live(),
            max_scroll: 0.0,
            sc: Scroll::new(0.0),
            over: 0.0,
            dragging_slider: false,
            row_press: None,
            ime_rect: (16, 84, 360, 48),
        };
        s.sync_home();
        s
    }

    pub fn sync_home(&mut self) {
        self.home.network = self.network.summary();
        self.home.bluetooth = self.bt.summary();
        self.home.display = self.display.summary();
        self.home.sound = self.sound.summary();
        self.home.battery = self.battery.summary();
        self.home.storage = self.storage.summary();
        self.home.apps = self.apps.summary();
        self.home.time = self.time.summary();
        self.home.about = self.about.summary();
        self.home.notifications = self.notify.summary();
        self.home.wallpaper = self.wall.summary();
    }

    fn summaries(&self) -> [String; 11] {
        [
            self.network.summary(),
            self.bt.summary(),
            self.display.summary(),
            self.sound.summary(),
            self.battery.summary(),
            self.storage.summary(),
            self.apps.summary(),
            self.time.summary(),
            self.about.summary(),
            self.notify.summary(),
            self.wall.summary(),
        ]
    }

    fn refresh_all(&mut self) {
        self.network.refresh();
        self.bt.refresh();
        self.display.refresh();
        self.sound.refresh();
        self.battery.refresh();
        self.storage.refresh();
        self.apps.refresh();
        self.time.refresh();
        self.about.refresh();
        self.notify.refresh();
        self.wall.refresh();
    }

    /// true, если summary() изменился. На Home обновляются все разделы.
    pub fn refresh_tick(&mut self) -> bool {
        let screen = self.nav.current();
        if screen == Screen::Home {
            let before = self.summaries();
            self.refresh_all();
            let changed = before != self.summaries();
            if changed {
                self.sync_home();
            }
            changed
        } else {
            let before = pages_ref!(self, screen, |p| p.summary());
            let _ = pages_mut!(self, screen, |p| p.refresh());
            let after = pages_ref!(self, screen, |p| p.summary());
            if before != after {
                self.sync_home();
                true
            } else {
                false
            }
        }
    }

    pub fn show_back(&self) -> bool {
        self.nav.current() != Screen::Home
    }

    pub fn wants_keyboard(&self) -> bool {
        let screen = self.nav.current();
        if screen == Screen::Home {
            return self.home.wants_keyboard();
        }
        pages_ref!(self, screen, |p| p.wants_keyboard()).unwrap_or(false)
    }

    /// Пароль — только если страница сама сказала. Поиск на домашнем экране не секрет.
    pub fn keyboard_secret(&self) -> bool {
        let screen = self.nav.current();
        if screen == Screen::Home {
            return self.home.keyboard_secret();
        }
        pages_ref!(self, screen, |p| p.keyboard_secret()).unwrap_or(false)
    }

    pub fn commit_text(&mut self, text: &str) {
        let screen = self.nav.current();
        if screen == Screen::Home {
            self.home.commit_text(text);
            return;
        }
        let _ = pages_mut!(self, screen, |p| p.commit_text(text));
    }

    pub fn preedit_text(&mut self, text: &str) {
        let screen = self.nav.current();
        if screen == Screen::Home {
            self.home.preedit_text(text);
            return;
        }
        let _ = pages_mut!(self, screen, |p| p.preedit_text(text));
    }

    /// Длины — как в text-input-v3 (байты вокруг курсора). Страницы и дом зовут ime.
    pub fn delete_surrounding(&mut self, before: usize, after: usize) {
        let screen = self.nav.current();
        if screen == Screen::Home {
            self.home.delete_surrounding(before, after);
            return;
        }
        let _ = pages_mut!(self, screen, |p| p.delete_surrounding(before, after));
    }

    pub fn header_back(&mut self) {
        if !self.show_back() {
            return;
        }
        let screen = self.nav.current();
        let handled = pages_mut!(self, screen, |p| p.on_back()).unwrap_or(false);
        if !handled {
            self.nav.pop();
        }
        self.sync_home();
    }

    pub fn press_content(&mut self, x: f32, content_y: f32) -> bool {
        if self.nav.current() == Screen::Home {
            return false;
        }
        let screen = self.nav.current();
        pages_mut!(self, screen, |p| p.on_press(x, content_y)).unwrap_or(false)
    }

    pub fn drag_content(&mut self, x: f32, content_y: f32) {
        let screen = self.nav.current();
        let _ = pages_mut!(self, screen, |p| p.on_drag(x, content_y));
    }

    pub fn release_content(&mut self) {
        let screen = self.nav.current();
        let _ = pages_mut!(self, screen, |p| p.on_release());
    }

    pub fn tap(&mut self, x: f32, content_y: f32) {
        let screen = self.nav.current();
        let effect = if screen == Screen::Home {
            self.home.on_tap(x, content_y)
        } else {
            pages_mut!(self, screen, |p| p.on_tap(x, content_y)).unwrap_or(Effect::None)
        };
        self.apply_effect(effect);
        self.sync_home();
    }

    fn apply_effect(&mut self, e: Effect) {
        match e {
            Effect::None | Effect::Dirty => {}
            Effect::Pop => self.nav.pop(),
            Effect::Push(screen) => {
                self.nav.push(screen);
                let s = self.nav.current();
                let _ = pages_mut!(self, s, |p| p.refresh());
            }
            Effect::Open(screen, view) => {
                self.open_screen(screen, &view);
                let _ = pages_mut!(self, screen, |p| p.refresh());
            }
        }
    }

    /// nav.set и, если view не пустой, page.show. Home через макрос не идёт.
    fn open_screen(&mut self, screen: Screen, view: &str) {
        self.nav.set(screen);
        if view.is_empty() {
            return;
        }
        let _ = pages_mut!(self, screen, |p| p.show(view));
    }

    /// Рисует кадр в Canvas n9-gfx (CPU-пиксели или запись команд GPU). lw/lh -- логический размер окна, dp.
    pub fn draw_to(&mut self, cv: &mut GCanvas, lw: f32, lh: f32) {
        let (dark, font) = self.display.appearance();
        let pressed_y = self.row_press;
        let screen = self.nav.current();
        let scroll = self.nav.scroll() + self.over;
        let SettingsApp {
            nav,
            home,
            network,
            bt,
            display,
            sound,
            battery,
            storage,
            apps,
            time,
            about,
            notify,
            wall,
            max_scroll,
            ime_rect,
            ..
        } = self;
        let mut c = Canvas { cv, scroll, vw: lw, vh: lh, focus_box: None, pressed_y };
        crate::theme::set_dark(dark);
        crate::theme::set_font_scale(font);
        c.clear();
        // содержимое прокручивается под шапкой: клип вместо перерисовки шапки поверх
        c.cv.push_clip(Rect::new(0.0, HEADER_H, lw, (lh - HEADER_H).max(0.0)));
        let (content_h, title, back) = match screen {
            Screen::Home => (home.draw(&mut c), "Настройки".to_string(), false),
            Screen::Network => (network.draw(&mut c), network.title(), true),
            Screen::Bluetooth => (bt.draw(&mut c), bt.title(), true),
            Screen::Display => (display.draw(&mut c), display.title(), true),
            Screen::Sound => (sound.draw(&mut c), sound.title(), true),
            Screen::Battery => (battery.draw(&mut c), battery.title(), true),
            Screen::Storage => (storage.draw(&mut c), storage.title(), true),
            Screen::Apps => (apps.draw(&mut c), apps.title(), true),
            Screen::DateTime => (time.draw(&mut c), time.title(), true),
            Screen::About => (about.draw(&mut c), about.title(), true),
            Screen::Notifications => (notify.draw(&mut c), notify.title(), true),
            Screen::Wallpaper => (wall.draw(&mut c), wall.title(), true),
        };
        c.cv.pop_clip();
        c.header(&title, back);
        if let Some([x, y, w, h]) = c.focus_box {
            if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() {
                *ime_rect = (x.round() as i32, y.round() as i32, w.round().max(1.0) as i32, h.round().max(1.0) as i32);
            }
        }
        // 24 dp снизу — полоса жестов композитора не закрывает последний ряд.
        let max = (content_h + 24.0 - (lh - HEADER_H)).max(0.0);
        *max_scroll = max;
        if nav.scroll() > max {
            nav.set_scroll(max);
        }
    }

    /// Где сейчас нарисовано содержимое: позиция списка плюс растяжение за краем.
    pub fn eff_scroll(&self) -> f32 {
        self.nav.scroll() + self.over
    }

    /// Положить драйвер на текущую позицию, скорость в ноль (касание ловит движение).
    pub fn scroll_grab(&mut self) {
        self.sc.max = self.max_scroll.max(0.0);
        self.sc.offset = self.eff_scroll();
        self.sc.vel = 0.0;
    }

    /// Сбросить растяжение и поставить драйвер на nav.scroll() (смена страницы, колесо, шина).
    pub fn scroll_reset(&mut self) {
        self.over = 0.0;
        self.sc.max = self.max_scroll.max(0.0);
        self.sc.jump(self.nav.scroll());
    }

    /// Перенести offset драйвера в nav.scroll() и растяжение.
    fn scroll_commit(&mut self) {
        let max = self.max_scroll.max(0.0);
        let o = if self.sc.offset.is_finite() { self.sc.offset } else { 0.0 };
        let inside = o.clamp(0.0, max);
        self.nav.set_scroll(inside);
        self.over = o - inside;
    }

    /// Палец ведёт список: dy -- дельта пальца с прошлого вызова (вниз > 0).
    pub fn scroll_drag(&mut self, dy: f32) {
        self.sc.max = self.max_scroll.max(0.0);
        self.sc.drag(dy);
        self.scroll_commit();
    }

    /// Палец ушёл. vy -- скорость пальца, dp/с, вниз > 0.
    pub fn scroll_release(&mut self, vy: f32) {
        self.sc.max = self.max_scroll.max(0.0);
        self.sc.end_drag(vy);
    }

    /// Инерция или пружина ещё идут.
    pub fn scroll_moving(&self) -> bool {
        self.sc.moving()
    }

    /// Шаг инерции и пружины. true -- нужен ещё кадр.
    pub fn scroll_step(&mut self, dt_ms: u64) -> bool {
        self.sc.max = self.max_scroll.max(0.0);
        let before = self.eff_scroll();
        let alive = self.sc.step(dt_ms);
        self.scroll_commit();
        alive || (self.eff_scroll() - before).abs() > 0.001
    }

    pub fn open_dump_page(&mut self, page: &str) -> Result<(), String> {
        if page != "display-dark" && page != "display-font" {
            self.display.force_appearance(false, 1.0);
        }
        match page {
            "home" => {
                self.nav.set(Screen::Home);
                self.home.clear_query();
            }
            "search" => {
                self.nav.set(Screen::Home);
                self.home.set_query("экран");
            }
            "search-empty" => {
                self.nav.set(Screen::Home);
                self.home.set_query("зубрёжка");
            }
            "network" => self.open_screen(Screen::Network, "hub"),
            "wifi" => self.open_screen(Screen::Network, "wifi"),
            "wifi-long" => self.open_screen(Screen::Network, "wifi-long"),
            "wifi-empty" => self.open_screen(Screen::Network, "wifi-empty"),
            "wifi-saved" => self.open_screen(Screen::Network, "wifi-saved"),
            "password" => self.open_screen(Screen::Network, "password"),
            "hotspot" => self.open_screen(Screen::Network, "hotspot"),
            "hotspot-empty" => self.open_screen(Screen::Network, "hotspot-empty"),
            "props" | "wifi-props" => self.open_screen(Screen::Network, "props"),
            "mobile" => self.open_screen(Screen::Network, "mobile"),
            "mobile-long" => self.open_screen(Screen::Network, "mobile-long"),
            "mobile-empty" => self.open_screen(Screen::Network, "mobile-empty"),
            "mobile-confirm" => self.open_screen(Screen::Network, "mobile-confirm"),
            "mobile-confirm-roam" => self.open_screen(Screen::Network, "mobile-confirm-roam"),
            "apn" => self.open_screen(Screen::Network, "apn"),
            "apn-empty" => self.open_screen(Screen::Network, "apn-empty"),
            "apn-edit" => self.open_screen(Screen::Network, "apn-edit"),
            "bluetooth" | "bt" => self.open_screen(Screen::Bluetooth, "list"),
            "bt-long" => self.open_screen(Screen::Bluetooth, "long"),
            "bt-empty" => self.open_screen(Screen::Bluetooth, "empty"),
            "pair" | "bt-pair" => self.open_screen(Screen::Bluetooth, "pair"),
            "sound" => self.open_screen(Screen::Sound, "main"),
            "sound-long" => self.open_screen(Screen::Sound, "long"),
            "sound-empty" => self.open_screen(Screen::Sound, "empty"),
            "ringtone" => self.open_screen(Screen::Sound, "ringtone"),
            "output" => self.open_screen(Screen::Sound, "output"),
            "output-empty" => self.open_screen(Screen::Sound, "output-empty"),
            "display" => self.open_screen(Screen::Display, "main"),
            "display-dark" => self.open_screen(Screen::Display, "dark"),
            "display-font" => self.open_screen(Screen::Display, "font"),
            "display-mode" => {
                self.open_screen(Screen::Display, "main");
                // Секция режимов ниже семи таймаутов. 460 dp — низ страницы, три режима целиком.
                self.nav.set_scroll(460.0);
            }
            "night" => self.open_screen(Screen::Display, "night"),
            "battery" => self.open_screen(Screen::Battery, "main"),
            "battery-empty" => self.open_screen(Screen::Battery, "empty"),
            "time" | "datetime" => self.open_screen(Screen::DateTime, "main"),
            "timezone" => self.open_screen(Screen::DateTime, "timezone"),
            "timezone-long" => self.open_screen(Screen::DateTime, "timezone-long"),
            "timezone-empty" => self.open_screen(Screen::DateTime, "timezone-empty"),
            "language" => self.open_screen(Screen::DateTime, "language"),
            "keyboard" => self.open_screen(Screen::DateTime, "keyboard"),
            "keyboard-empty" => self.open_screen(Screen::DateTime, "keyboard-empty"),
            "apps" => self.open_screen(Screen::Apps, "list"),
            "apps-long" => self.open_screen(Screen::Apps, "long"),
            "apps-empty" => self.open_screen(Screen::Apps, "empty"),
            "defaults" => self.open_screen(Screen::Apps, "defaults"),
            "defaults-empty" => self.open_screen(Screen::Apps, "defaults-empty"),
            "storage" => self.open_screen(Screen::Storage, "main"),
            "storage-long" => self.open_screen(Screen::Storage, "long"),
            "storage-empty" => self.open_screen(Screen::Storage, "empty"),
            "about" => self.open_screen(Screen::About, "main"),
            "about-long" => self.open_screen(Screen::About, "long"),
            "about-empty" => self.open_screen(Screen::About, "empty"),
            "wallpaper" | "wall" => self.open_screen(Screen::Wallpaper, "main"),
            "wallpaper-empty" => self.open_screen(Screen::Wallpaper, "empty"),
            "notifications" => self.open_screen(Screen::Notifications, "main"),
            "notifications-empty" => self.open_screen(Screen::Notifications, "empty"),
            "notifications-long" => self.open_screen(Screen::Notifications, "long"),
            other => {
                return Err(format!(
                    "неизвестная страница «{other}». Допустимо: {}",
                    crate::dump::PAGES.join(", ")
                ));
            }
        }
        Ok(())
    }

    pub fn run() {
        // До окна: второй запуск только зовёт Open и выходит.
        let page = requested_page();
        let bus = crate::instance::claim(&page);
        let conn = Connection::connect_to_env().expect("n9-settings: нет Wayland");
        let (globals, mut eq) = registry_queue_init::<WlApp>(&conn).expect("n9-settings: реестр Wayland");
        let qh = eq.handle();
        let compositor = CompositorState::bind(&globals, &qh).expect("n9-settings: нет wl_compositor");
        let xdg = XdgShell::bind(&globals, &qh).expect("n9-settings: нет xdg_shell");
        let shm = Shm::bind(&globals, &qh).expect("n9-settings: нет wl_shm");
        let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
        let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
        let ti_mgr: Option<tim::ZwpTextInputManagerV3> = globals.bind(&qh, 1..=1, ()).ok();
        let activation: Option<xdg_activation_v1::XdgActivationV1> = match globals.bind(&qh, 1..=1, ()) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("n9-settings: нет xdg_activation_v1 ({e}), активация окна недоступна");
                None
            }
        };

        let surface = compositor.create_surface(&qh);
        let (viewport, frac_scale) = match (&viewporter, &fsmgr) {
            (Some(v), Some(m)) => {
                let frac = m.get_fractional_scale(&surface, &qh, ());
                let vp = v.get_viewport(&surface, &qh, ());
                (Some(vp), Some(frac))
            }
            _ => (None, None),
        };
        let window = xdg.create_window(surface, WindowDecorations::None, &qh);
        window.set_title("Настройки");
        window.set_app_id("n9-settings");
        window.set_maximized();
        window.commit();

        let (lw, lh) = theme::dump_logical();
        let scale = std::env::var("N9_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.75);
        // пул растёт по требованию; в GPU-режиме остаётся почти пустым
        let pool = SlotPool::new(4096, &shm).expect("n9-settings: пул shm");
        let mut gfx = Gfx::new().expect("n9-settings: шрифты n9-gfx");
        let gpu = if n9_gfx::present::gpu_wanted() {
            let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
            match GpuWin::new(dpy, &mut gfx) {
                Ok(g) => Some(g),
                Err(e) => {
                    eprintln!("n9-settings: shm-fallback (GPU недоступен: {e})");
                    None
                }
            }
        } else {
            eprintln!("n9-settings: cpu (N9_GPU=0)");
            None
        };
        let mut app = WlApp {
            registry: RegistryState::new(&globals),
            seat: SeatState::new(&globals, &qh),
            output: OutputState::new(&globals, &qh),
            shm,
            window,
            qh,
            viewport,
            _fractional: frac_scale,
            _viewporter: viewporter,
            _fsmgr: fsmgr,
            pool,
            gfx,
            gpu,
            last_tick: Instant::now(),
            samples: Vec::new(),
            scale,
            int_scale: 1,
            lw: lw.round().max(1.0) as u32,
            lh: lh.round().max(1.0) as u32,
            configured: false,
            frame_pending: false,
            dirty: true,
            exit: false,
            app: {
                let mut a = SettingsApp::new_live();
                // --page / N9_PAGE (из шторки): сразу открыть раздел. Пароль не логируем.
                if !page.is_empty() {
                    if let Err(e) = a.open_dump_page(&page) {
                        eprintln!("n9-settings: {e}");
                    }
                }
                a
            },
            touch: None,
            pointer: None,
            touch_id: None,
            ti_mgr,
            ti: None,
            ti_entered: false,
            ti_on: false,
            ti_secret: false,
            ti_rect: (0, 0, 1, 1),
            ti_pending: TiPending::default(),
            press: None,
            bus,
            activation,
        };

        // Кадр только по wl_surface.frame, когда dirty. poll 1500 мс — refresh, не busy-loop.
        // eventfd будит сразу на Open, без ожидания таймаута.
        loop {
            if app.exit {
                break;
            }
            let _ = eq.flush();
            if eq.dispatch_pending(&mut app).is_err() {
                break;
            }
            if let Some(guard) = eq.prepare_read() {
                let efd = app.bus.as_ref().map(|b| b.raw_fd()).unwrap_or(-1);
                let mut fds = [
                    libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
                    libc::pollfd { fd: efd, events: libc::POLLIN, revents: 0 },
                ];
                let nfd: libc::nfds_t = if efd >= 0 { 2 } else { 1 };
                let r = unsafe { libc::poll(fds.as_mut_ptr(), nfd, 1500) };
                if r > 0 {
                    if efd >= 0 && fds[1].revents & libc::POLLIN != 0 {
                        app.take_bus();
                    }
                    if fds[0].revents & libc::POLLIN != 0 {
                        if guard.read().is_err() {
                            break;
                        }
                    } else {
                        drop(guard);
                    }
                } else {
                    drop(guard);
                    if r == 0 && app.app.refresh_tick() {
                        app.dirty = true;
                    }
                }
            }
            if eq.dispatch_pending(&mut app).is_err() {
                break;
            }
            if app.configured && !app.frame_pending {
                app.tick_fling();
                if app.dirty {
                    app.draw();
                }
            }
            app.sync_text_input();
        }
    }
}

#[derive(Clone, Copy)]
struct Press {
    x0: f32,
    y0: f32,
    scroll0: f32,
    ly: f32,
    scrolling: bool,
}

struct TiPending {
    commit: Option<String>,
    preedit: Option<String>,
    del: Option<(u32, u32)>,
}

impl Default for TiPending {
    fn default() -> Self {
        Self { commit: None, preedit: None, del: None }
    }
}

struct WlApp {
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    shm: Shm,
    window: Window,
    qh: QueueHandle<WlApp>,
    viewport: Option<wp_viewport::WpViewport>,
    _fractional: Option<fs::WpFractionalScaleV1>,
    _viewporter: Option<wp_viewporter::WpViewporter>,
    _fsmgr: Option<fsm::WpFractionalScaleManagerV1>,
    pool: SlotPool,
    gfx: Gfx,
    gpu: Option<GpuWin>,
    /// Инерция прокрутки (dp/с) и отсчёт времени между кадрами.
    last_tick: Instant,
    /// Последние точки пальца при прокрутке: (время, y) для скорости отпускания.
    samples: Vec<(Instant, f32)>,
    scale: f64,
    int_scale: i32,
    lw: u32,
    lh: u32,
    configured: bool,
    frame_pending: bool,
    dirty: bool,
    exit: bool,
    app: SettingsApp,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    touch_id: Option<i32>,
    ti_mgr: Option<tim::ZwpTextInputManagerV3>,
    ti: Option<ti::ZwpTextInputV3>,
    ti_entered: bool,
    ti_on: bool,
    ti_secret: bool,
    ti_rect: (i32, i32, i32, i32),
    ti_pending: TiPending,
    press: Option<Press>,
    bus: Option<Instance>,
    activation: Option<xdg_activation_v1::XdgActivationV1>,
}

impl WlApp {
    fn eff_scale(&self) -> f64 {
        if self.viewport.is_some() {
            self.scale.max(0.5)
        } else {
            self.int_scale.max(1) as f64
        }
    }

    fn content_y(y: f32, scroll: f32) -> f32 {
        y + scroll - HEADER_H
    }

    fn draw(&mut self) {
        let s = self.eff_scale();
        let (pw, ph) = buffer_px(self.lw as f64, self.lh as f64, s, output_px(&self.output));
        if pw == 0 || ph == 0 {
            return;
        }
        let (lw, lh) = (self.lw, self.lh);
        let qh = self.qh.clone();
        let surf = self.window.wl_surface().clone();
        let viewport = self.viewport.clone();
        let int_scale = self.int_scale;
        let set_scale = |surf: &wl_surface::WlSurface| {
            if let Some(vp) = &viewport {
                surf.set_buffer_scale(1);
                vp.set_destination(lw as i32, lh as i32);
            } else {
                surf.set_buffer_scale(int_scale.max(1));
            }
        };
        if let Some(gpu) = self.gpu.as_mut() {
            let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
            let app = &mut self.app;
            let r = gpu.render(
                sp,
                pw,
                ph,
                s as f32,
                &mut self.gfx,
                |c| app.draw_to(c, lw as f32, lh as f32),
                || {
                    set_scale(&surf);
                    surf.frame(&qh, surf.clone());
                },
            );
            match r {
                Ok(()) => {
                    self.frame_pending = true;
                    self.dirty = false;
                    return;
                }
                Err(e) => {
                    eprintln!("n9-settings: GPU-кадр не удался ({e}); переходим на wl_shm");
                    if let Some(g) = self.gpu.as_mut() {
                        g.drop_surface();
                    }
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
            let mut c = GCanvas::new(canvas, pw, ph, s as f32, &mut self.gfx);
            self.app.draw_to(&mut c, lw as f32, lh as f32);
        }
        if !abgr {
            n9_gfx::present::swap_rb(canvas);
        }
        set_scale(&surf);
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        surf.frame(&qh, surf.clone());
        self.frame_pending = true;
        let _ = buffer.attach_to(&surf);
        self.window.commit();
        self.dirty = false;
    }

    /// Шаг инерции и пружины: вызывается раз в кадр (по frame callback), пока палец не на экране.
    fn tick_fling(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_millis() as u64;
        self.last_tick = now;
        if !self.app.scroll_moving() {
            return;
        }
        // Следующий кадр -- только пока движение живо или список ещё сдвинулся. Таймера нет.
        if self.app.scroll_step(dt.max(1)) {
            self.dirty = true;
        }
    }

    fn set_ti_type(t: &ti::ZwpTextInputV3, secret: bool) {
        if secret {
            t.set_content_type(
                ti::ContentHint::HiddenText | ti::ContentHint::SensitiveData,
                ti::ContentPurpose::Password,
            );
        } else {
            t.set_content_type(ti::ContentHint::None, ti::ContentPurpose::Normal);
        }
    }

    fn sync_text_input(&mut self) {
        let want = self.app.wants_keyboard();
        let secret = self.app.keyboard_secret();
        let rect = self.app.ime_rect;
        let Some(t) = self.ti.clone() else { return };
        if !self.ti_entered {
            return;
        }
        if want && !self.ti_on {
            t.enable();
            Self::set_ti_type(&t, secret);
            t.set_cursor_rectangle(rect.0, rect.1, rect.2.max(1), rect.3.max(1));
            t.commit();
            self.ti_on = true;
            self.ti_secret = secret;
            self.ti_rect = rect;
        } else if !want && self.ti_on {
            t.disable();
            t.commit();
            self.ti_on = false;
        } else if want && self.ti_on && (rect != self.ti_rect || secret != self.ti_secret) {
            if secret != self.ti_secret {
                Self::set_ti_type(&t, secret);
                self.ti_secret = secret;
            }
            if rect != self.ti_rect {
                t.set_cursor_rectangle(rect.0, rect.1, rect.2.max(1), rect.3.max(1));
                self.ti_rect = rect;
            }
            t.commit();
        }
    }

    fn down(&mut self, x: f32, y: f32) {
        // Новое касание гасит инерцию, в том числе по шапке.
        self.app.scroll_grab();
        self.samples.clear();
        if y < HEADER_H {
            if self.app.show_back() && back_hit(x, y) {
                self.app.header_back();
                self.app.scroll_reset();
                self.dirty = true;
            }
            self.press = None;
            self.app.dragging_slider = false;
            self.app.row_press = None;
            return;
        }
        self.samples.push((Instant::now(), y));
        let eff = self.app.eff_scroll();
        let cy = Self::content_y(y, eff);
        self.app.dragging_slider = self.app.press_content(x, cy);
        self.press = Some(Press { x0: x, y0: y, scroll0: eff, ly: y, scrolling: false });
        self.app.row_press = if self.app.dragging_slider { None } else { Some(cy) };
        self.dirty = true;
    }

    fn motion(&mut self, x: f32, y: f32) {
        let Some(p) = self.press else { return };
        if self.app.dragging_slider {
            let cy = Self::content_y(y, self.app.eff_scroll());
            self.app.drag_content(x, cy);
            self.app.row_press = None;
            self.dirty = true;
            return;
        }
        self.push_sample(y);
        let mut scrolling = p.scrolling;
        let mut from = p.ly;
        if !scrolling && ((y - p.y0).abs() > 8.0 || (x - p.x0).abs() > 8.0) {
            scrolling = true;
            // порог пройден: догоняем путь от точки касания, дальше только дельты
            from = p.y0;
            if let Some(pp) = &mut self.press {
                pp.scrolling = true;
            }
            self.app.row_press = None;
        }
        if scrolling {
            // 1:1 внутри, резинка за краем (n9_gfx::Scroll).
            self.app.scroll_drag(y - from);
            if let Some(pp) = &mut self.press {
                pp.ly = y;
            }
            self.dirty = true;
        }
    }

    fn up(&mut self) {
        self.app.row_press = None;
        let Some(p) = self.press.take() else { return };
        if self.app.dragging_slider {
            self.app.release_content();
            self.app.dragging_slider = false;
            self.app.sync_home();
            self.dirty = true;
            return;
        }
        if !p.scrolling {
            let cy = Self::content_y(p.y0, p.scroll0);
            self.app.scroll_release(0.0);
            let before = (self.app.nav.current(), self.app.nav.stack.len());
            self.app.tap(p.x0, cy);
            if !self.app.scroll_moving() || before != (self.app.nav.current(), self.app.nav.stack.len()) {
                self.app.scroll_reset();
            }
            self.dirty = true;
        } else {
            self.fling_from_samples();
        }
    }

    /// Точки только за 120 мс: старше выкидываем, чтобы отпустить палец без хвоста.
    fn push_sample(&mut self, y: f32) {
        let now = Instant::now();
        self.samples.push((now, y));
        let mut keep_from = 0;
        for (i, (t, _)) in self.samples.iter().enumerate() {
            if now.saturating_duration_since(*t) < Duration::from_millis(120) {
                keep_from = i;
                break;
            }
            keep_from = i + 1;
        }
        if keep_from > 0 && keep_from <= self.samples.len() {
            self.samples.drain(0..keep_from);
        }
    }

    /// Скорость по точкам за 120 мс. Меньше двух или палец стоял — 0, инерции нет.
    fn fling_from_samples(&mut self) {
        let now = Instant::now();
        // fling_velocity -- скорость списка (палец вверх > 0), Scroll ждёт скорость пальца.
        let v = nav::fling_velocity(&self.samples, now);
        self.samples.clear();
        self.app.scroll_release(-v);
        self.last_tick = now;
        self.dirty = true;
    }

    fn cancel_ptr(&mut self) {
        if self.app.dragging_slider {
            self.app.release_content();
            self.app.dragging_slider = false;
        }
        self.app.row_press = None;
        if self.press.take().map(|p| p.scrolling).unwrap_or(false) {
            self.app.scroll_release(0.0);
            self.last_tick = Instant::now();
        }
        self.samples.clear();
        self.dirty = true;
    }

    /// Open с шины: страница, dirty, xdg_activation если токен не пуст. Токен в лог не пишем.
    fn take_bus(&mut self) {
        let Some(bus) = self.bus.as_ref() else { return };
        let items = bus.take();
        if items.is_empty() {
            return;
        }
        self.samples.clear();
        self.press = None;
        self.app.row_press = None;
        self.app.dragging_slider = false;
        for (page, token) in items {
            if !page.is_empty() {
                if let Err(e) = self.app.open_dump_page(&page) {
                    eprintln!("n9-settings: {e}");
                }
            }
            if !token.is_empty() {
                if let Some(act) = &self.activation {
                    act.activate(token, self.window.wl_surface());
                }
            }
        }
        self.app.sync_home();
        self.app.scroll_reset();
        self.dirty = true;
    }

    fn apply_ti(&mut self) {
        let p = std::mem::take(&mut self.ti_pending);
        if let Some((before, after)) = p.del {
            self.app.delete_surrounding(before as usize, after as usize);
            self.dirty = true;
        }
        if let Some(text) = p.commit {
            self.app.commit_text(&text);
            self.dirty = true;
        }
        if let Some(text) = p.preedit {
            self.app.preedit_text(&text);
            self.dirty = true;
        }
    }
}

impl CompositorHandler for WlApp {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        self.int_scale = f.max(1);
        if self.viewport.is_none() {
            self.dirty = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for WlApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for WlApp {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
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

impl SeatHandler for WlApp {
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
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl TouchHandler for WlApp {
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
        if self.touch_id.is_none() {
            self.touch_id = Some(id);
            self.down(pos.0 as f32, pos.1 as f32);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if self.touch_id == Some(id) {
            self.touch_id = None;
            self.up();
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, pos: (f64, f64)) {
        if self.touch_id == Some(id) {
            self.motion(pos.0 as f32, pos.1 as f32);
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.touch_id = None;
        self.cancel_ptr();
    }
}

impl PointerHandler for WlApp {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Press { .. } => self.down(x, y),
                PointerEventKind::Release { .. } => self.up(),
                PointerEventKind::Motion { .. } => self.motion(x, y),
                PointerEventKind::Axis { vertical, .. } => {
                    if !self.app.dragging_slider {
                        self.app.nav.add_scroll(vertical.absolute as f32, self.app.max_scroll);
                        self.app.scroll_reset();
                        self.dirty = true;
                    }
                }
                _ => {}
            }
        }
    }
}

impl ShmHandler for WlApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for WlApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_viewporter::WpViewporter, ()> for WlApp {
    fn event(_: &mut Self, _: &wp_viewporter::WpViewporter, _: wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_viewport::WpViewport, ()> for WlApp {
    fn event(_: &mut Self, _: &wp_viewport::WpViewport, _: wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fsm::WpFractionalScaleManagerV1, ()> for WlApp {
    fn event(_: &mut Self, _: &fsm::WpFractionalScaleManagerV1, _: fsm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fs::WpFractionalScaleV1, ()> for WlApp {
    fn event(app: &mut Self, _: &fs::WpFractionalScaleV1, e: fs::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let fs::Event::PreferredScale { scale } = e {
            if scale > 0 {
                app.scale = scale as f64 / 120.0;
                app.dirty = true;
            }
        }
    }
}
impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for WlApp {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<tim::ZwpTextInputManagerV3, ()> for WlApp {
    fn event(_: &mut Self, _: &tim::ZwpTextInputManagerV3, _: tim::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ti::ZwpTextInputV3, ()> for WlApp {
    fn event(b: &mut Self, _: &ti::ZwpTextInputV3, e: ti::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ti::Event::Enter { .. } => {
                b.ti_entered = true;
                b.ti_on = false;
                b.sync_text_input();
            }
            ti::Event::Leave { .. } => {
                let was = b.ti_on;
                b.ti_entered = false;
                b.ti_on = false;
                b.ti_pending = TiPending::default();
                if was {
                    b.app.preedit_text("");
                    b.dirty = true;
                }
            }
            ti::Event::PreeditString { text, .. } => b.ti_pending.preedit = Some(text.unwrap_or_default()),
            ti::Event::CommitString { text } => b.ti_pending.commit = Some(text.unwrap_or_default()),
            ti::Event::DeleteSurroundingText { before_length, after_length } => {
                b.ti_pending.del = Some((before_length, after_length));
            }
            ti::Event::Done { .. } => b.apply_ti(),
            _ => {}
        }
    }
}

delegate_compositor!(WlApp);
delegate_output!(WlApp);
delegate_shm!(WlApp);
delegate_seat!(WlApp);
delegate_touch!(WlApp);
delegate_pointer!(WlApp);
delegate_xdg_shell!(WlApp);
delegate_xdg_window!(WlApp);
delegate_registry!(WlApp);

/// Размер текущего режима первого wl_output (для снапа буфера к режиму вывода).
fn output_px(state: &OutputState) -> Option<(i32, i32)> {
    use wayland_client::protocol::wl_output::Transform as T;
    let o = state.outputs().next()?;
    let i = state.info(&o)?;
    let m = i.modes.iter().find(|m| m.current)?;
    let (w, h) = m.dimensions;
    Some(if matches!(i.transform, T::_90 | T::_270 | T::Flipped90 | T::Flipped270) { (h, w) } else { (w, h) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dump_known_pages_and_unknown() {
        let mut app = SettingsApp::new_demo();
        assert!(app.open_dump_page("notifications").is_ok());
        assert_eq!(app.nav.current(), Screen::Notifications);
        assert!(app.open_dump_page("mobile-confirm").is_ok());
        assert_eq!(app.nav.current(), Screen::Network);
        assert!(app.open_dump_page("display-mode").is_ok());
        assert_eq!(app.nav.current(), Screen::Display);
        assert!(app.nav.scroll() >= 400.0, "{}", app.nav.scroll());
        let err = app.open_dump_page("нет-такой-страницы").unwrap_err();
        assert!(err.contains("неизвестная"), "{err}");
    }

    fn long_app() -> SettingsApp {
        let mut app = SettingsApp::new_demo();
        app.max_scroll = 300.0;
        app
    }

    #[test]
    fn list_rubber_bands_at_both_edges_and_springs_back() {
        let mut app = long_app();
        app.scroll_grab();
        // тянем вниз у самого верха: 100 dp пальцем, видно меньше и без жёсткого упора
        app.scroll_drag(100.0);
        assert!(app.over < 0.0 && app.over > -100.0 * 0.6, "{}", app.over);
        assert_eq!(app.nav.scroll(), 0.0);
        assert!(app.eff_scroll() < 0.0);
        app.scroll_release(0.0);
        let mut n = 0;
        while app.scroll_step(16) && n < 400 {
            n += 1;
        }
        assert!(n > 3 && n < 400, "пружина идёт несколько кадров: {n}");
        assert!(app.over.abs() < 0.5 && app.nav.scroll() < 0.5);
        // низ
        app.scroll_grab();
        app.scroll_drag(-(300.0 + 120.0));
        assert!(app.over > 0.0, "{}", app.over);
        assert_eq!(app.nav.scroll(), 300.0);
        app.scroll_release(0.0);
        while app.scroll_step(16) {}
        assert!(app.over.abs() < 0.5 && (app.nav.scroll() - 300.0).abs() < 0.5);
    }

    #[test]
    fn list_flings_with_decay_and_stops_inside() {
        let mut app = long_app();
        app.scroll_grab();
        app.scroll_drag(-40.0);
        let at = app.nav.scroll();
        app.scroll_release(-1500.0);
        assert!(app.scroll_moving());
        let mut frames = 0;
        let mut last = at;
        while app.scroll_step(16) && frames < 600 {
            assert!(app.nav.scroll() >= last - 0.001, "монотонно");
            last = app.nav.scroll();
            frames += 1;
        }
        assert!(frames > 5 && frames < 600);
        assert!(app.nav.scroll() > at + 30.0 && app.nav.scroll() <= 300.0);
        assert!(!app.scroll_moving());
    }

    #[test]
    fn grabbing_a_bouncing_list_keeps_position_and_stops_it() {
        let mut app = long_app();
        app.scroll_grab();
        app.scroll_drag(80.0);
        app.scroll_release(0.0);
        app.scroll_step(32);
        let eff = app.eff_scroll();
        assert!(eff < 0.0);
        app.scroll_grab();
        assert!((app.sc.offset - eff).abs() < 1e-4 && app.sc.vel == 0.0);
    }
}
