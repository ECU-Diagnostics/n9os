// Модель, жесты и отрисовка оболочки (без Wayland): стол, ящик, статус-бар, шторка, полоска жестов,
// недавние, OSD. Координаты — dp (393×816 при масштабе 2.75), экранные.
use crate::anim::*;
use crate::draw::*;
use crate::icons::IconCache;
use crate::apps::{App, Config};
use crate::osd;
use crate::sys::{self, Status};
use std::time::{Duration, Instant};

#[path = "shade.rs"]
mod shade;
#[path = "tile_text.rs"]
pub(crate) mod tile_text;
#[path = "shade_sheet.rs"]
mod shade_sheet;
#[path = "notif.rs"]
mod notif;
#[path = "notif_act.rs"]
mod notif_act;
#[path = "mpris.rs"]
mod mpris;
#[path = "qs_net.rs"]
mod qs_net;
#[path = "qs_dev.rs"]
mod qs_dev;
#[path = "qs_cap.rs"]
mod qs_cap;
#[path = "qs_look.rs"]
mod qs_look;
#[path = "qs_extra.rs"]
mod qs_extra;
#[path = "qs_menu.rs"]
mod qs_menu;
#[path = "shade_header.rs"]
mod shade_header;
#[path = "shade_vol.rs"]
mod shade_vol;
#[path = "home_layout.rs"]
mod home_layout;
#[path = "arrange.rs"]
mod arrange;
#[path = "home_menu.rs"]
mod home_menu;
#[path = "launch.rs"]
mod launch;
#[path = "gest.rs"]
mod gest;
#[path = "tasks.rs"]
pub mod tasks;
#[path = "home.rs"]
mod home;
#[path = "desk_types.rs"]
pub mod desk_types;
#[path = "nav.rs"]
pub mod nav;
#[path = "shell_extra.rs"]
mod shell_extra;
#[path = "mime_open.rs"]
mod mime_open;
#[path = "thumb_cap.rs"]
pub mod thumb_cap;
#[path = "desk_grid.rs"]
mod desk_grid;
#[path = "desk_input.rs"]
mod desk_input;
#[path = "ctxmenu.rs"]
mod ctxmenu;
#[path = "desk_fs.rs"]
mod desk_fs;
#[path = "desk_live.rs"]
mod desk_live;
#[path = "desk_host.rs"]
mod desk_host;

pub const SLOP: f32 = 8.0;
pub const BAR_H: f32 = 30.0;
/// Высота нижней панели кнопок (была полоска жестов 20 dp).
pub const GEST_H: f32 = 48.0;
/// Диагональ короче этого пути (dp) с осями ближе AMBIG_RATIO не решаем: ждём явной оси.
const AMBIG_DIST: f32 = 16.0;
/// Во сколько раз одна ось должна превосходить другую, чтобы направление считалось ясным.
const AMBIG_RATIO: f32 = 1.3;
/// Путь (dp), после которого явная «чужая» ось окончательно мертвит жест.
const DEAD_MIN: f32 = 24.0;
/// Преобладание чужой оси (раз), при котором жест мёртвый.
const DEAD_RATIO: f32 = 2.0;
/// Касание без событий дольше этого (мс) считается залипшим (потерян up/cancel); новый down его вытесняет.
const STALE_TOUCH_MS: u128 = 600;

/// Явно ли жест ушёл по чужой оси: путь ≥ DEAD_MIN и горизонталь > DEAD_RATIO вертикали,
/// либо (если `also_wrong_vertical`) вертикаль в неверную сторону доминирует так же.
fn axis_foreign(dx: f32, dy: f32, also_wrong_vertical: bool) -> bool {
    if dx.hypot(dy) < DEAD_MIN {
        return false;
    }
    dx.abs() > DEAD_RATIO * dy.abs() || (also_wrong_vertical && dy.abs() > DEAD_RATIO * dx.abs())
}

pub const D_HOME: u32 = 1;
pub const D_BAR: u32 = 2;
pub const D_SHADE: u32 = 4;
pub const D_GEST: u32 = 8;
pub const D_RECENTS: u32 = 16;
pub const D_OSD: u32 = 32;
pub const D_POPUP: u32 = 64;
pub const D_ALL: u32 = 127;
pub const POP_H: f32 = 96.0;
const POP_SHOW_MS: u64 = 4000;
/// Сколько ждать окна после запуска, прежде чем повторный тап запустит второй экземпляр.
const LAUNCH_GUARD: Duration = Duration::from_secs(8);
/// Заставка запуска живёт не дольше: окно могло открыться без новой активации.
const SPLASH_MAX: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Src {
    Home,
    Bar,
    Gest,
    Shade,
    Recents,
    Popup,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tile {
    Wifi,
    Mobile,
    Bt,
    Torch,
    Mute,
    Lock,
    Airplane,
    Hotspot,
    Dnd,
    Settings,
    Sound,
    Battery,
    Caffeine,
    Power,
    Screenshot,
    Record,
    Theme,
    Night,
    Keyboard,
    Rotate,
    Location,
    /// Масштаб интерфейса: крупно 2.75 / средне 2.25 / мелко 1.75 (как плитка в KDE).
    Scale,
    /// OTG: порт USB как хост (флешка, мышь через переходник) или только зарядка.
    Otg,
    /// Запасной идентификатор. Новые плитки шторки его не показывают.
    Na(u8),
}

impl Tile {
    /// Страница n9-settings для длинного нажатия / тапа по подписи (None — плитка без подробностей).
    pub fn detail(self) -> Option<&'static str> {
        shade::page_for(self)
    }
}

const LONG_PRESS: Duration = Duration::from_millis(450);
/// Палец у края при перестановке значков: через столько листаем страницу.
const EDGE_HOLD: Duration = Duration::from_millis(500);
/// Зона у бокового края (dp), где палец с значком листает страницы.
const EDGE_ZONE: f32 = 28.0;

/// Какой лист шторки: слева сверху тянут уведомления, справа — быстрые настройки (как в Plasma Mobile).
/// Оба листа открываются одной стадией на весь экран.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum ShadeKind {
    Notifs,
    #[default]
    Quick,
}

impl ShadeKind {
    /// Лист по месту касания: левая половина экрана — уведомления.
    pub fn from_x(x: f32, screen_w: f32) -> Self {
        if x < screen_w / 2.0 { ShadeKind::Notifs } else { ShadeKind::Quick }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    App(usize),
    Popup,
    Tile(Tile),
    TileDetail(Tile),
    Page(usize),
    Bright,
    Volume,
    PowerBtn,
    SettingsBtn,
    Card(u32),
    ClearNotifs,
    PwOff,
    PwReboot,
    PwLock,
    PwLogout,
    Top(usize),
    /// Крестик на карточке (мышь/тач без смаха).
    CloseCard(usize),
    ClearTops,
    /// Строка быстрого меню Wi-Fi/Bluetooth.
    MenuRow(u16),
    MenuBack,
    MenuToggle,
    /// Кнопка действия уведомления: id и индекс пары.
    NotifAct(u32, u8),
    /// Свернуть/развернуть группу (хеш имени приложения).
    Group(u16),
    ConfirmYes,
    ConfirmNo,
    MprisPrev,
    MprisPlay,
    MprisNext,
    MenuOpen,
    MenuHide,
    MenuAbout,
    AboutClose,
    Dismiss,
}

#[derive(Debug, Clone)]
pub enum Action {
    Launch(String),
    Settings,
    Lock,
    PowerOff,
    Reboot,
    SetWifi(bool),
    SetWwan(bool),
    SetBt(bool),
    SetTorch(bool),
    /// on, прежние wifi/wwan/bt (для восстановления)
    SetAirplane(bool, bool, bool, bool),
    SetHotspot(bool),
    SetDnd(bool),
    SetCaffeine(bool),
    /// Открыть n9-settings на странице (шторка закрывается).
    Detail(&'static str),
    ToggleMute,
    SetBright(f32),
    SetVolume(f32),
    ShowDesktop(bool),
    MinimizeAll,
    ActivateTop(usize),
    /// Закрыть окно по постоянному id (индекс мог сдвинуться до разбора действия).
    CloseTop(u64),
    /// Кнопка «Закрыть» панели: закрыть активное окно приложения.
    CloseActive,
    /// true — экран задач открыт: снять миниатюры окон; false — закрыт: оборвать и забыть.
    CaptureThumbs(bool),
    /// Задачи композитора (org.n9.Comp1.ShowOverview / ToggleOverview).
    CompOverview(tasks::CompCmd),
    NotifDismiss(u32),
    NotifDismissAll,
    NotifRefresh,
    NotifInvoke(u32, String),
    ShadeOpened(bool),
    /// Жест «назад» с полоски. Реальный фокус предыдущего окна — заявка L1 (main.rs).
    Back,
}

#[derive(Clone, Debug)]
pub struct Notif {
    pub id: u32,
    pub app: String,
    pub icon: String,
    pub summary: String,
    pub body: String,
    pub ts_ms: i64,
}

/// «Домой» сворачивает окно? Нет — уже свёрнутое (лишний запрос рвёт анимацию
/// ухода домой в композиторе) и окно звонка/будильника: в «Задачах» их нет,
/// свёрнутое не вернуть (B1). Список — как LOCK_ALLOWED_APP_IDS композитора.
/// Окно, которое кнопка «Закрыть» может закрыть: не свёрнуто, не скрыто, не звонок и не будильник.
pub fn close_takes(top: &Top) -> bool {
    minimize_all_takes(top) && !top.hidden
}

pub fn minimize_all_takes(top: &Top) -> bool {
    !top.minimized && !matches!(top.app_id.as_str(), "n9-callui" | "n9-alarm")
}

#[derive(Clone, Debug, Default)]
pub struct Top {
    /// Постоянный номер окна (не индекс: индексы сдвигаются при закрытии).
    pub id: u64,
    /// Порядковый номер последней активации: больше = свежее. Задаёт порядок карточек.
    pub seq: u64,
    pub title: String,
    pub app_id: String,
    pub minimized: bool,
    pub activated: bool,
    pub hidden: bool,
}

struct Hit {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    act: Act,
}

fn hit_test(hits: &[Hit], x: f32, y: f32) -> Option<Act> {
    hits.iter().rev().find(|h| x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h).map(|h| h.act.clone())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Pending,
    Slider(Act2),
    ShadeDrag { p0: f32, y0: f32 },
    Card(u32),
    NScroll(f32),
    /// страница плиток: горизонтальный свайп
    TilePage,
    RScroll(f32),
    RClose(u64),
    PopupSwipe,
    Gest,
    HomePage,
    Arrange,
    Dead,
    /// Прокрутка быстрого меню сетей или устройств.
    MenuScroll(f32),
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Act2 {
    Bright,
    Volume,
}

struct Touch {
    src: Src,
    id: i32,
    x0: f32,
    y0: f32,
    x: f32,
    y: f32,
    mode: Mode,
    act: Option<Act>,
    hist: Vec<(Instant, f32, f32)>,
    last_move: Instant,
    app_open: bool,
    down: Instant,
    /// Палец ушёл за SLOP, а режим ещё не выбран (ждём ясного направления): отпускание — не тап.
    slopped: bool,
}

impl Touch {
    /// Скорость (dp/с) по y и x за последние ~100 мс.
    fn vel(&self, now: Instant) -> (f32, f32) {
        let recent: Vec<_> = self.hist.iter().filter(|(t, _, _)| now.duration_since(*t) < Duration::from_millis(120)).collect();
        if recent.len() < 2 {
            return (0.0, 0.0);
        }
        let (a, b) = (recent[0], recent[recent.len() - 1]);
        let dt = b.0.duration_since(a.0).as_secs_f32().max(0.008);
        ((b.2 - a.2) / dt, (b.1 - a.1) / dt)
    }
}

pub struct Res {
    pub fonts: Fonts,
    pub icons: IconCache,
}

pub struct Shell {
    pub r: Res,
    pub apps: Vec<App>,
    pub st: Status,
    pub time: String,
    pub date: String,
    pub notifs: Vec<Notif>,
    pub has_notifd: bool,
    pub tops: Vec<Top>,
    pub has_tops: bool,
    pub wall: Option<tiny_skia::Pixmap>,
    /// Размер обоев, уже лежащих в видеопамяти (тогда `wall` = None: CPU-копия ~10 МБ освобождена).
    pub wall_gpu: Option<(u32, u32)>,
    /// Обоев нет ни в памяти, ни в видеопамяти: main перечитает файл и перерисует.
    pub wall_lost: bool,
    /// Чернила статус-бара. Тёмные по умолчанию — на светлом столе не пропадают.
    pub bar_ink: Rgb,
    pub screen: (f32, f32),
    pub dirty: u32,
    // шторка: один лист на весь экран, shade — выезд 0..1
    pub shade: f32,
    shade_tw: Option<Tween>,
    pub shade_kind: ShadeKind,
    pub power_t: f32,
    power_tw: Option<Tween>,
    nscroll: f32,
    card_dx: (u32, f32),
    /// Возврат недотянутой карточки на место: (id, твин смещения).
    card_back: Option<(u32, Tween)>,
    // недавние
    pub recents: f32,
    recents_tw: Option<Tween>,
    pub rscroll: f32,
    /// Пружина прокрутки (бросок, подтяжка после закрытия карточки). Скорость продолжает палец.
    rscroll_sp: Option<tasks::Sp>,
    /// Позиция по dy в момент захвата оси: карточка ведётся пальцем от нуля, без прыжка на порог.
    rlock_dy: f32,
    ranim: tasks::Anim,
    rtick: Option<Instant>,
    /// Какую-то карточку закрыли руками: когда колода опустеет, плавно уходим домой.
    rclosed_any: bool,
    /// Уходящие карточки (анимация закрытия).
    /// Когда после «Закрыть все» закрыть сам экран.
    // OSD
    pub osd: Option<(String, f32, Instant)>,
    pressed: Option<Act>,
    touch: Option<Touch>,
    actions: Vec<Action>,
    hits_home: Vec<Hit>,
    hits_shade: Vec<Hit>,
    hits_rec: Vec<Hit>,
    last_emit: Instant,
    local_set: Instant,
    /// страница плиток шторки и смещение пальца при свайпе
    pub tpage: usize,
    tdx: f32,
    /// wifi/wwan/bt до включения режима полёта
    pre_air: (bool, bool, bool),
    pub fast_poll: bool,
    // heads-up
    pub popup: Option<Notif>,
    pub popup_p: f32,
    popup_tw: Option<Tween>,
    popup_closing: bool,
    pub popup_drag: f32,
    popup_until: Instant,
    popup_hold: bool,
    pub locked: bool,
    pub dnd: bool,
    net: qs_net::State,
    dev: qs_dev::State,
    cap: qs_cap::State,
    look: qs_look::State,
    extra: qs_extra::State,
    qmenu: qs_menu::State,
    nui: notif::Ui,
    nact: notif_act::State,
    mpris: mpris::State,
    hdr: shade_header::State,
    // стол: все приложения иконками. `order` — плоский порядок (источник истины), `pages` — его нарезка
    pub order: Vec<usize>,
    /// id скрытых со стола приложений (сохраняются в home-layout.txt)
    pub hidden: Vec<String>,
    pub pages: Vec<Vec<usize>>,
    pub page: usize,
    pub page_dx: f32,
    page_tw: Option<Tween>,
    /// Палец у края во время перетаскивания: куда листать (-1 влево, 1 вправо) и с какого момента.
    edge_hold: Option<(i8, Instant)>,
    tick: Instant,
    pub menu: Option<home_menu::Menu>,
    pub about: Option<usize>,
    pub drag: Option<arrange::Drag>,
    pub launch: Option<launch::Anim>,
    /// id .desktop последнего запуска. L1 читает его в ветке Action::Launch и берёт xdg-activation токен.
    pub launch_app_id: Option<String>,
    /// Миниатюры окон по `Top.id`, уже в размере колодца карточки. Живут, пока открыт экран задач.
    pub thumbs: std::collections::HashMap<u64, tasks::Thumb>,
    /// Кадры по app_id: смена порядка окон не теряет снимок, пока колодец ещё пуст.
    thumbs_by_id: thumb_cap::Store,
    desk: desk_host::Host,
    /// Растёт при каждой смене каталога приложений: прогрев значков сверяется с ним, а не только с числом.
    pub apps_gen: u32,
    /// Запуск ушёл, окна ещё нет: повторные тапы по тому же значку не плодят процессы (было 7 kweather за 6 с).
    launch_pending: Option<(String, Instant)>,
    /// Заставка запуска: приложение (индекс), начало, самая свежая активация и число окон на момент запуска.
    pub splash: Option<(usize, Instant, u64, usize)>,
}

/// События ввода от text-input-v3 (экранная клавиатура).
#[derive(Debug, Clone, PartialEq)]
pub enum TextEv {
    Commit(String),
    Delete(u32, u32),
    Preedit(String),
}

/// Жест «назад», когда слой оболочки не открыт. Клавиши не шлём: случайный Escape
/// на этом телефоне попадает в набор номера. Закрытие слоёв — `Shell::apply_back`.
pub fn perform_back() {}

/// Будильник главного цикла для потока списков шторки.
pub fn set_menu_wake(wake: crate::dbus::Wake) {
    qs_menu::set_wake(wake);
}

impl Shell {
    /// Порт OTG по сохранённому выбору — один раз при старте оболочки.
    pub fn restore_otg_at_start(&mut self) {
        qs_dev::restore_otg_at_start(self);
    }

    pub fn new(apps: Vec<App>, cfg: &Config) -> Self {
        let (order, hidden) = home_layout::restore(&apps);
        let pages = home_layout::paginate(&order, &home_layout::geom(393.0, 816.0));
        let now = Instant::now();
        let desk = desk_host::Host::open(&cfg.desktop_mode, &apps);
        Shell {
            r: Res { fonts: Fonts::new(), icons: IconCache::default() },
            apps,
            st: Status::default(),
            time: sys::clock(),
            date: sys::date_ru(),
            notifs: vec![],
            has_notifd: false,
            tops: vec![],
            has_tops: false,
            wall: None,
            wall_gpu: None,
            wall_lost: false,
            bar_ink: [0x23, 0x26, 0x29],
            screen: (393.0, 816.0),
            dirty: D_ALL,
            shade: 0.0,
            shade_tw: None,
            shade_kind: ShadeKind::Quick,
            power_t: 0.0,
            power_tw: None,
            nscroll: 0.0,
            card_dx: (0, 0.0),
            card_back: None,
            recents: 0.0,
            recents_tw: None,
            rscroll: 0.0,
            rlock_dy: 0.0,
            ranim: tasks::Anim::default(),
            rtick: None,
            rclosed_any: false,
            osd: None,
            pressed: None,
            touch: None,
            actions: vec![],
            hits_home: vec![],
            hits_shade: vec![],
            hits_rec: vec![],
            last_emit: now,
            local_set: now - Duration::from_secs(10),
            tpage: 0,
            tdx: 0.0,
            pre_air: (true, true, false),
            fast_poll: false,
            popup: None,
            popup_p: 0.0,
            popup_tw: None,
            popup_closing: false,
            popup_drag: 0.0,
            popup_until: now,
            popup_hold: false,
            locked: false,
            dnd: false,
            net: qs_net::State::default(),
            dev: qs_dev::State::default(),
            cap: qs_cap::State::default(),
            look: qs_look::State::default(),
            extra: qs_extra::State::default(),
            qmenu: qs_menu::State::default(),
            nui: notif::Ui::default(),
            nact: notif_act::State::default(),
            mpris: mpris::State::default(),
            hdr: shade_header::State::default(),
            order,
            hidden,
            pages,
            page: 0,
            page_dx: 0.0,
            page_tw: None,
            edge_hold: None,
            tick: now,
            menu: None,
            about: None,
            drag: None,
            launch: None,
            launch_app_id: None,
            thumbs: Default::default(),
            thumbs_by_id: thumb_cap::Store::default(),
            desk,
            apps_gen: 0,
            rscroll_sp: None,
            launch_pending: None,
            splash: None,
        }
    }

    /// Размер экрана в dp. От него зависит, сколько строк на страницах, поэтому страницы пересобираются.
    pub fn set_screen(&mut self, screen: (f32, f32)) {
        if self.screen != screen {
            self.screen = screen;
            self.repage();
        }
    }

    /// Страницы стола из плоского порядка по текущей геометрии.
    pub fn repage(&mut self) {
        self.pages = home_layout::paginate(&self.order, &home_layout::geom(self.screen.0, self.screen.1));
        self.clamp_page();
    }

    /// Новый каталог приложений после пересканирования. Порядок, скрытые и открытые меню/перетаскивание
    /// переносятся по id: индексы в `apps` сдвигаются, позиции значков на столе остаются.
    pub fn set_apps(&mut self, new: Vec<App>) -> bool {
        if new == self.apps {
            return false;
        }
        let id_of = |apps: &[App], i: usize| apps.get(i).map(|a| a.id.clone());
        let saved: Vec<String> = self.order.iter().filter_map(|&i| id_of(&self.apps, i)).collect();
        let menu = self.menu.as_ref().and_then(|m| id_of(&self.apps, m.app));
        let about = self.about.and_then(|i| id_of(&self.apps, i));
        let drag = self.drag.as_ref().and_then(|d| id_of(&self.apps, d.app));
        let launch = self.launch.as_ref().and_then(|l| id_of(&self.apps, l.app));
        let find = |new: &[App], id: &Option<String>| id.as_ref().and_then(|id| new.iter().position(|a| &a.id == id));
        self.order = home_layout::resolve(&new, &saved, &self.hidden);
        match find(&new, &menu) {
            Some(i) => {
                if let Some(m) = self.menu.as_mut() {
                    m.app = i;
                }
            }
            None => self.menu = None,
        }
        self.about = find(&new, &about);
        match find(&new, &drag) {
            Some(i) => {
                let pos = self.order.iter().position(|&o| o == i);
                if let (Some(d), Some(pos)) = (self.drag.as_mut(), pos) {
                    d.app = i;
                    d.origin = pos;
                    d.hover = None;
                } else {
                    self.drag = None;
                }
            }
            None => self.drag = None,
        }
        match find(&new, &launch) {
            Some(i) => {
                if let Some(l) = self.launch.as_mut() {
                    l.app = i;
                }
            }
            None => self.launch = None,
        }
        self.desk.set_apps(&new);
        self.apps = new;
        self.apps_gen = self.apps_gen.wrapping_add(1);
        self.repage();
        self.dirty |= D_ALL;
        true
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    pub fn set_clock(&mut self) {
        let t = sys::clock();
        if t != self.time {
            self.time = t;
            self.date = sys::date_ru();
            self.dirty |= D_BAR | D_SHADE | D_HOME;
        }
    }

    pub fn set_status(&mut self, mut s: Status) {
        if self.local_set.elapsed() < Duration::from_secs(4) {
            s.bright = self.st.bright;
            s.volume = self.st.volume;
        }
        if s != self.st {
            self.st = s;
            self.dirty |= D_BAR | D_SHADE;
        }
        if self.shade_open() && shade::poll_due(Instant::now()) {
            shade::on_poll(self);
        }
    }

    /// Список Wi-Fi/Bluetooth в меню шторки дозрел в фоне после пробуждения цикла.
    pub fn menu_loaded(&mut self) {
        if qs_menu::take_loaded(self) {
            self.dirty |= D_SHADE;
        }
    }

    // ---------- состояние видимости ----------
    pub fn need_shade(&self) -> bool {
        self.shade > 0.001
            || self.shade_tw.is_some()
            || matches!(self.touch.as_ref().map(|t| t.mode), Some(Mode::ShadeDrag { .. }))
    }
    pub fn need_recents(&self) -> bool {
        self.recents > 0.001 || self.recents_tw.is_some()
    }
    pub fn need_popup(&self) -> bool {
        self.popup.is_some()
    }
    pub fn need_osd(&self) -> bool {
        self.osd.is_some()
    }
    pub fn shade_open(&self) -> bool {
        self.shade > 0.5
    }
    /// Какие поверхности требуют продолжения анимации.
    pub fn anim_mask(&self) -> u32 {
        let mut m = 0;
        if self.page_tw.is_some() || self.launch.is_some() || self.splash.is_some() {
            m |= D_HOME;
        }
        if self.shade_tw.is_some() || self.card_back.is_some() || self.power_tw.is_some() {
            m |= D_SHADE;
        }
        if self.recents_tw.is_some() || self.rscroll_sp.is_some() || self.ranim.active() || self.thumbs_fading() {
            m |= D_RECENTS;
        }
        if self.popup_tw.is_some() {
            m |= D_POPUP;
        }
        m
    }

    pub fn update(&mut self, now: Instant) {
        if self.desk.tick(now) {
            self.flush_desk();
            self.dirty |= D_HOME;
        }
        if let Some(t) = self.page_tw {
            self.page_dx = t.at(now);
            self.dirty |= D_HOME;
            if t.done(now) {
                self.page_dx = t.to;
                self.page_tw = None;
            }
        }
        self.tick = now;
        if let Some(t) = self.shade_tw {
            self.shade = t.at(now);
            self.dirty |= D_SHADE;
            if t.done(now) {
                self.shade = t.to;
                self.shade_tw = None;
                if self.shade == 0.0 {
                    self.power_t = 0.0;
                    self.power_tw = None;
                    self.actions.push(Action::ShadeOpened(false));
                    self.fast_poll = false;
                }
            }
        }
        if let Some((id, t)) = self.card_back {
            self.card_dx = (id, t.at(now));
            self.dirty |= D_SHADE;
            if t.done(now) {
                self.card_dx = (0, 0.0);
                self.card_back = None;
            }
        }
        if let Some(t) = self.power_tw {
            self.power_t = t.at(now);
            self.dirty |= D_SHADE;
            if t.done(now) {
                self.power_t = t.to;
                self.power_tw = None;
            }
        }
        if let Some(t) = self.recents_tw {
            self.recents = t.at(now);
            self.dirty |= D_RECENTS;
            if t.done(now) {
                self.recents = t.to;
                self.recents_tw = None;
            }
        }
        self.update_recents(now);
        self.update_popup(now);
        self.long_press(now);
        self.edge_flip(now);
        if let Some((_, _, start)) = self.osd {
            let age = now.saturating_duration_since(start).as_millis() as u32;
            let total = osd::IN_MS + osd::HOLD_MS + osd::OUT_MS;
            if age >= total {
                self.osd = None;
                self.dirty |= D_OSD;
            } else {
                let hold_end = osd::IN_MS + osd::HOLD_MS;
                if age < osd::IN_MS || age >= hold_end {
                    self.dirty |= D_OSD;
                }
            }
        }
        if let Some((_, start, seq0, n0)) = self.splash {
            // Окно появилось (новое или свежая активация) или вышел срок — заставку снять.
            let shown = self.tops.iter().any(|t| !t.minimized && !t.hidden && (t.seq > seq0)) || self.tops.len() > n0;
            if shown || now.saturating_duration_since(start) > SPLASH_MAX {
                self.splash = None;
                self.dirty |= D_HOME;
            }
        }
        let launch_done = self.launch.as_ref().is_some_and(|a| a.done(now));
        if self.launch.is_some() {
            self.dirty |= D_HOME;
        }
        if launch_done {
            if let Some(a) = self.launch.take() {
                if let Some(app) = self.apps.get(a.app) {
                    self.launch_app_id = Some(app.id.clone());
                    self.launch_pending = Some((app.id.clone(), now));
                    let seq0 = self.tops.iter().map(|t| t.seq).max().unwrap_or(0);
                    self.splash = Some((a.app, now, seq0, self.tops.len()));
                    self.actions.push(Action::Launch(app.exec.clone()));
                }
            }
        }
    }

    /// Длинное нажатие: плитка шторки — страница настроек; иконка стола — перенос; иконка ящика — меню.
    fn long_press(&mut self, now: Instant) {
        let Some(t) = &self.touch else { return };
        if t.mode != Mode::Pending || t.slopped || now < t.down + LONG_PRESS {
            return;
        }
        if t.src == Src::Shade {
            if self.power_t > 0.5 {
                return;
            }
            if let Some(Act::Tile(k) | Act::TileDetail(k)) = t.act {
                if let Some(pg) = k.detail() {
                    if let Some(t) = &mut self.touch {
                        t.mode = Mode::Dead;
                    }
                    self.pressed = None;
                    self.actions.push(Action::Detail(pg));
                    self.close_shade();
                    self.dirty |= D_SHADE;
                }
            }
            return;
        }
        if t.src != Src::Home || (t.x - t.x0).hypot(t.y - t.y0) > SLOP {
            return;
        }
        let Some(Act::App(i)) = t.act else { return };
        let (x, y) = (t.x, t.y);
        if self.menu.is_none() && self.about.is_none() {
            if let Some(drag) = arrange::begin(&self.order, i, x, y) {
                self.drag = Some(drag);
                if let Some(t) = &mut self.touch {
                    t.mode = Mode::Arrange;
                }
                self.pressed = None;
                self.dirty |= D_HOME;
            }
        }
    }

    /// Палец у края во время перетаскивания дольше EDGE_HOLD листает страницу, значок остаётся под пальцем.
    fn edge_flip(&mut self, now: Instant) {
        let Some((dir, since)) = self.edge_hold else { return };
        if self.drag.is_none() {
            self.edge_hold = None;
            return;
        }
        if now.saturating_duration_since(since) < EDGE_HOLD {
            return;
        }
        let w = self.screen.0;
        let next = self.page as i32 + dir as i32;
        if next < 0 || next as usize >= self.pages.len() {
            self.edge_hold = None;
            return;
        }
        self.page = next as usize;
        self.page_dx = dir as f32 * w;
        self.page_tw = Some(Tween::new(self.page_dx, 0.0, 0.25));
        self.edge_hold = Some((dir, now));
        self.rehover();
        self.dirty |= D_HOME;
    }

    /// Пересчитать цель вставки по текущему положению пальца (после смены страницы).
    fn rehover(&mut self) {
        let g = home_layout::geom(self.screen.0, self.screen.1);
        let len = self.order.len();
        let page = self.page;
        if let Some(d) = &mut self.drag {
            let (x, y) = (d.x, d.y);
            arrange::move_to(d, &g, page, len, x, y);
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let mut d: Option<Instant> = None;
        let mut push = |t: Instant| d = Some(d.map(|x| x.min(t)).unwrap_or(t));
        if let Some(t) = &self.touch {
            if t.mode == Mode::Pending {
                let arm = match (t.src, &t.act) {
                    (Src::Shade, Some(Act::Tile(k) | Act::TileDetail(k))) if k.detail().is_some() => true,
                    (Src::Home, Some(Act::App(_))) => true,
                    _ => false,
                };
                if arm {
                    push(t.down + LONG_PRESS);
                }
            }
        }
        if self.popup.is_some() && !self.popup_closing && !self.popup_hold {
            push(self.popup_until);
        }
        if let Some(o) = &self.osd {
            push(osd_wake(o.2));
        }
        if let Some(t) = self.desk.deadline() {
            push(t);
        }
        if let (Some((_, since)), Some(_)) = (self.edge_hold, &self.drag) {
            push(since + EDGE_HOLD);
        }
        d
    }

    // ---------- текст ----------
    /// Клавиатуре нужен фокус, только пока в столе переименовывают файл.
    pub fn want_text(&self) -> bool {
        self.desk.renaming()
    }
    /// Текст вокруг каретки: поле переименования.
    pub fn text_surround(&self) -> String {
        self.desk.rename_buf().unwrap_or_default()
    }
    pub fn text_event(&mut self, e: TextEv) {
        if self.desk.renaming() {
            self.desk.on_text(&e);
            self.flush_desk();
            self.dirty |= D_HOME;
        }
    }

    // ---------- heads-up ----------
    /// Показать карточку. Не показывает при DND и на экране блокировки.
    pub fn show_popup(&mut self, n: Notif, now: Instant) -> bool {
        if self.dnd || self.locked {
            return false;
        }
        self.popup = Some(n);
        self.popup_closing = false;
        self.popup_drag = 0.0;
        self.popup_hold = false;
        self.popup_until = now + Duration::from_millis(POP_SHOW_MS);
        self.popup_tw = Some(Tween::new(self.popup_p, 1.0, 0.2));
        self.dirty |= D_POPUP;
        true
    }
    pub fn hide_popup(&mut self) {
        if self.popup.is_none() || self.popup_closing {
            return;
        }
        self.popup_closing = true;
        self.popup_hold = false;
        self.popup_tw = Some(Tween::new(self.popup_p, 0.0, 0.18));
        self.dirty |= D_POPUP;
    }
    fn update_popup(&mut self, now: Instant) {
        if self.popup.is_none() {
            return;
        }
        if let Some(t) = self.popup_tw {
            self.popup_p = t.at(now);
            self.dirty |= D_POPUP;
            if t.done(now) {
                self.popup_p = t.to;
                self.popup_tw = None;
                if self.popup_closing {
                    self.popup = None;
                    self.popup_closing = false;
                    self.popup_p = 0.0;
                    self.popup_drag = 0.0;
                }
            }
        }
        if self.popup.is_some() && !self.popup_closing && !self.popup_hold && now >= self.popup_until {
            self.hide_popup();
        }
    }

    pub fn show_osd(&mut self, kind: &str, v: f32) {
        // Третье поле — момент появления: альфа OSD считается от него (вход, удержание, уход).
        self.osd = Some((kind.to_string(), v.clamp(0.0, 1.0), Instant::now()));
        self.dirty |= D_OSD;
    }

    /// Твин листа шторки к 0 (закрыта) или 1 (открыта). Уже достигнутое не трогаем.
    fn tween_shade_to(&mut self, shade: f32) {
        self.tween_shade_fling(shade, 0.0);
    }
    /// То же, но доводка стартует со скорости пальца `pv` (доли листа в секунду, вниз > 0).
    fn tween_shade_fling(&mut self, shade: f32, pv: f32) {
        if self.shade != shade {
            self.shade_tw = Some(Tween::fling(self.shade, shade, 0.25, pv));
        } else {
            self.shade_tw = None;
        }
        self.dirty |= D_SHADE;
    }
    fn mark_shade_open(&mut self) {
        self.actions.push(Action::ShadeOpened(true));
        self.actions.push(Action::NotifRefresh);
        self.fast_poll = true;
        shade::on_open(self);
    }
    pub fn open_shade(&mut self) {
        self.open_shade_kind(ShadeKind::Quick);
    }
    pub fn open_shade_kind(&mut self, k: ShadeKind) {
        self.shade_kind = k;
        self.tween_shade_to(1.0);
        self.mark_shade_open();
    }
    pub fn close_shade(&mut self) {
        self.tween_shade_to(0.0);
    }
    pub fn open_recents(&mut self) {
        if tasks::comp_overview_wanted() {
            self.actions.push(Action::CompOverview(tasks::CompCmd::Show(true)));
            return;
        }
        self.rscroll = 0.0;
        self.rscroll_sp = None;
        self.ranim.clear();
        self.rtick = None;
        self.rclosed_any = false;
        self.recents_tw = Some(Tween::new(self.recents, 1.0, 0.22));
        self.actions.push(Action::CaptureThumbs(true));
        self.dirty |= D_RECENTS;
    }
    pub fn close_recents(&mut self) {
        if tasks::comp_overview_wanted() {
            // Домой, Назад к слоям, блокировка: задачи композитора тоже закрыть.
            self.actions.push(Action::CompOverview(tasks::CompCmd::Show(false)));
        }
        self.recents_tw = Some(Tween::new(self.recents, 0.0, 0.2));
        self.actions.push(Action::CaptureThumbs(false));
        self.dirty |= D_RECENTS;
    }

    /// Карточки по свежести: индексы в `tops`, без закрываемых.
    pub fn recent_order(&self) -> Vec<usize> {
        tasks::order(&self.tops)
    }

    fn thumbs_fading(&self) -> bool {
        self.recents > 0.0 && self.thumbs.values().any(|t| t.born.elapsed().as_secs_f32() < tasks::FADE_S)
    }

    fn update_recents(&mut self, now: Instant) {
        if self.recents <= 0.0 && self.recents_tw.is_none() {
            self.rtick = None;
            return;
        }
        let dt = match self.rtick {
            Some(p) => now.saturating_duration_since(p).as_secs_f32().min(0.05),
            None => 1.0 / 60.0,
        };
        let moving = self.update_recents_dt(dt);
        self.rtick = if moving { Some(now) } else { None };
        // Память: закрыто и анимация кончилась -- снимки не нужны.
        if !self.need_recents() && !self.thumbs.is_empty() {
            self.thumbs.clear();
        }
    }

    /// Шаг анимации экрана задач на `dt` секунд; true, если нужен следующий кадр.
    fn update_recents_dt(&mut self, dt: f32) -> bool {
        let ord = self.recent_order();
        let n = ord.len();
        let touching_scroll = matches!(self.touch.as_ref().map(|t| t.mode), Some(Mode::RScroll(_)));
        {
            let list: Vec<(u64, &str, &str)> = ord.iter().map(|&i| (self.tops[i].id, self.tops[i].title.as_str(), self.tops[i].app_id.as_str())).collect();
            self.ranim.sync(&list, tasks::travel(self.screen.1));
        }
        // прокрутка: бросок или подтяжка, если колода стала короче
        let mx = tasks::max_scroll(n);
        if !touching_scroll {
            if self.rscroll_sp.is_none() && self.rscroll > mx + 0.05 {
                self.rscroll_sp = Some(tasks::Sp::new(self.rscroll, 0.0, mx, 22.0));
            }
            if let Some(sp) = self.rscroll_sp.as_mut() {
                if sp.target > mx {
                    sp.target = mx;
                }
                let moving = sp.step(dt);
                self.rscroll = sp.x;
                self.dirty |= D_RECENTS;
                if !moving {
                    self.rscroll_sp = None;
                }
            }
        }
        let animating = self.ranim.step(dt);
        if animating || self.ranim.active() {
            self.dirty |= D_RECENTS;
        }
        // последняя карточка почти ушла: плавно домой
        if self.rclosed_any && n == 0 && !self.recents_closing() && !self.ranim.flying_before(0.55) {
            self.close_recents();
        }
        animating || self.rscroll_sp.is_some()
    }

    /// Закрыть карточку `tops[i]` с анимацией. `oy` -- на сколько её уже смахнули (<= 0), `vy` -- скорость пальца (dp/с).
    fn start_close(&mut self, i: usize, oy: f32, vy: f32, delay: f32) {
        let Some(id) = self.tops.get(i).map(|t| t.id) else { return };
        // карточка может ещё не попасть в анимацию (кнопка сразу после открытия): завести на её месте, до скрытия
        if self.ranim.get(id).is_none() {
            let ord = self.recent_order();
            let list: Vec<(u64, &str, &str)> = ord.iter().map(|&k| (self.tops[k].id, self.tops[k].title.as_str(), self.tops[k].app_id.as_str())).collect();
            self.ranim.sync(&list, tasks::travel(self.screen.1));
        }
        self.tops[i].hidden = true;
        self.ranim.fly(id, oy.min(0.0), vy, delay);
        self.rclosed_any = true;
        self.actions.push(Action::CloseTop(id));
        self.dirty |= D_RECENTS;
    }

    /// Снимок слоёв для D-Bus `Back`/`Recents`. Шторка `qmenu` сюда не входит.
    pub fn nav_snap(&self) -> desk_types::NavSnap {
        desk_types::NavSnap { locked: self.locked, shade: self.shade, recents: self.recents }
    }

    /// Закрыть верхний слой (меню значка, шторка, задачи). false — слоя нет, клавишу не шлём.
    pub fn apply_back(&mut self) -> bool {
        if self.menu.is_some() || self.about.is_some() {
            self.menu = None;
            self.about = None;
            self.dirty |= D_HOME;
            return true;
        }
        match nav::back(&self.nav_snap()) {
            Some(desk_types::Layer::Shade) => {
                self.close_shade();
                true
            }
            Some(desk_types::Layer::Recents) => {
                self.close_recents();
                true
            }
            None => {
                if self.desk.back() {
                    self.dirty |= D_HOME;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Повторный вызов при уже открытых задачах закрывает их. На блокировке — ничего.
    /// Есть окно для кнопки «Закрыть».
    pub fn closable(&self) -> bool {
        self.tops.iter().any(close_takes)
    }

    pub fn toggle_recents(&mut self) {
        match nav::recents(&self.nav_snap()) {
            // Свой слой закрыт, а открыты ли задачи композитора — знает только он.
            nav::RecentsCmd::Open if tasks::comp_overview_wanted() => {
                self.actions.push(Action::CompOverview(tasks::CompCmd::Toggle))
            }
            nav::RecentsCmd::Open => self.open_recents(),
            nav::RecentsCmd::Close => self.close_recents(),
            nav::RecentsCmd::Ignore => {}
        }
    }
    fn set_power(&mut self, on: bool) {
        self.power_tw = Some(Tween::new(self.power_t, if on { 1.0 } else { 0.0 }, 0.18));
        self.dirty |= D_SHADE;
    }

    pub fn tile_pages(&self) -> usize {
        shade::page_count(self)
    }
    /// Верх сетки плиток в быстрых настройках.
    fn tiles_top(&self) -> f32 {
        shade::QS_TILES
    }
    fn notif_view(&self) -> (f32, f32) {
        shade::notif_bounds(self.screen.1)
    }
    fn notif_max(&self) -> f32 {
        let (t, b) = self.notif_view();
        (notif::content_height(self) - (b - t)).max(0.0)
    }

    // ---------- касания ----------
    fn origin(&self, src: Src) -> f32 {
        if src == Src::Gest {
            self.screen.1 - GEST_H
        } else {
            0.0
        }
    }

    pub fn touch_down(&mut self, src: Src, id: i32, lx: f32, ly: f32, now: Instant, app_open: bool) {
        let (x, y) = (lx, ly + self.origin(src));
        if src == Src::Home && self.splash.take().is_some() {
            // Касание стола во время заставки: снять её, касание идёт дальше как обычно.
            self.dirty |= D_HOME;
        }
        if self.desk_wants(src) {
            self.desk.pointer_down(id, x, y, now, self.screen);
            self.flush_desk();
            self.dirty |= D_HOME;
            return;
        }
        if let Some(old) = &self.touch {
            // Потерян up/cancel: тот же id снова, либо старое касание давно молчит — сбрасываем и берём новое.
            // Живой второй палец (старое двигается) по-прежнему игнорируем.
            let silent = now.saturating_duration_since(old.hist.last().map_or(old.down, |h| h.0)).as_millis();
            if old.id == id || (silent > STALE_TOUCH_MS && old.mode != Mode::Arrange) {
                self.touch_cancel();
            } else {
                return;
            }
        }
        if src == Src::Home && self.page_tw.is_some() {
            self.page_dx = 0.0;
            self.page_tw = None;
        }
        let act = match src {
            Src::Home => hit_test(&self.hits_home, x, y),
            Src::Shade => hit_test(&self.hits_shade, x, y),
            Src::Recents => hit_test(&self.hits_rec, x, y),
            Src::Popup => {
                self.popup_hold = true;
                Some(Act::Popup)
            }
            _ => None,
        };
        let mut mode = Mode::Pending;
        if src == Src::Gest {
            mode = Mode::Gest;
            self.dirty |= D_GEST;
        }
        if src == Src::Shade && self.power_t < 0.5 {
            match act {
                Some(Act::Bright) => mode = Mode::Slider(Act2::Bright),
                Some(Act::Volume) => mode = Mode::Slider(Act2::Volume),
                _ => {}
            }
        }
        if let (Src::Shade, Mode::Slider(_)) = (src, mode) {
            // сразу применить значение под пальцем
        }
        let mut t = Touch { src, id, x0: x, y0: y, x, y, mode, act: act.clone(), hist: vec![(now, x, y)], last_move: now, app_open, down: now, slopped: false };
        if let Mode::Slider(a) = mode {
            self.slide(a, x, now, true);
        } else {
            self.pressed = act;
            self.dirty |= D_HOME | D_SHADE | D_RECENTS;
        }
        if src == Src::Shade && self.shade_tw.is_some() {
            self.shade_tw = None;
            t.mode = Mode::ShadeDrag { p0: self.shade, y0: y };
        }
        self.touch = Some(t);
    }

    fn slide(&mut self, a: Act2, x: f32, now: Instant, force: bool) {
        let v = shade_vol::slider_frac(x, self.screen.0);
        match a {
            Act2::Bright => self.st.bright = shade_vol::bright_value(v),
            Act2::Volume => {
                self.st.volume = v;
                self.st.muted = false;
            }
        }
        self.local_set = now;
        self.dirty |= D_SHADE;
        if force || now.duration_since(self.last_emit) > Duration::from_millis(70) {
            self.last_emit = now;
            self.actions.push(match a {
                Act2::Bright => Action::SetBright(shade_vol::bright_value(v)),
                Act2::Volume => Action::SetVolume(v),
            });
        }
    }

    pub fn touch_move(&mut self, id: i32, lx: f32, ly: f32, now: Instant) {
        if self.desk.owns(id) {
            self.desk.pointer_move(id, lx, ly, now);
            self.flush_desk();
            self.dirty |= D_HOME;
            return;
        }
        let Some(mut t) = self.touch.take() else { return };
        if t.id != id {
            self.touch = Some(t);
            return;
        }
        let (x, y) = (lx, ly + self.origin(t.src));
        t.x = x;
        t.y = y;
        t.hist.push((now, x, y));
        if t.hist.len() > 12 {
            t.hist.remove(0);
        }
        let (dx, dy) = (x - t.x0, y - t.y0);
        if (dx * dx + dy * dy).sqrt() > 2.0 {
            t.last_move = now;
        }
        let h = self.screen.1;
        match t.mode {
            Mode::Pending => {
                let dist = (dx * dx + dy * dy).sqrt();
                if dist > SLOP {
                    self.pressed = None;
                    t.slopped = true;
                    self.dirty |= D_HOME | D_SHADE | D_RECENTS;
                    let vertical = dy.abs() >= dx.abs();
                    // Диагональ без явного преобладания оси: рано решать, ждём следующих движений.
                    let ambiguous = dist < AMBIG_DIST && dy.abs().max(dx.abs()) < AMBIG_RATIO * dy.abs().min(dx.abs());
                    let decided = if ambiguous && t.src != Src::Gest {
                        Mode::Pending
                    } else {
                    match t.src {
                        Src::Bar => {
                            if vertical && dy > 0.0 {
                                self.shade_tw = None;
                                self.shade = self.shade.max(0.0);
                                self.shade_kind = ShadeKind::from_x(t.x0, self.screen.0);
                                self.actions.push(Action::ShadeOpened(true));
                                self.actions.push(Action::NotifRefresh);
                                self.fast_poll = true;
                                Mode::ShadeDrag { p0: 0.0, y0: t.y0 }
                            } else {
                                Mode::Pending
                            }
                        }
                        Src::Home => {
                            let modal = self.menu.is_some() || self.about.is_some();
                            if !vertical {
                                if !modal && self.drag.is_none() {
                                    Mode::HomePage
                                } else {
                                    Mode::Pending
                                }
                            } else if modal || dy < 0.0 {
                                // Свайп вверх по столу ничего не открывает: меню приложений нет.
                                Mode::Dead
                            } else {
                                self.shade_tw = None;
                                self.shade_kind = ShadeKind::from_x(t.x0, self.screen.0);
                                self.actions.push(Action::ShadeOpened(true));
                                self.actions.push(Action::NotifRefresh);
                                self.fast_poll = true;
                                Mode::ShadeDrag { p0: 0.0, y0: t.y0 }
                            }
                        }
                        Src::Shade => {
                            let (nl_top, nl_bot) = shade::notif_bounds(h);
                            let in_list = self.shade_kind == ShadeKind::Notifs && t.y0 >= nl_top && t.y0 < nl_bot;
                            // Список едет, пока есть куда: вверх до конца, вниз до начала.
                            // На краю жест уходит листу (вверх — закрыть).
                            let nmax = self.notif_max();
                            let keep_scroll = (dy < 0.0 && self.nscroll < nmax) || (dy > 0.0 && self.nscroll > 0.0);
                            if self.power_t > 0.5 || self.hdr.confirm != shade_header::Confirm::None {
                                Mode::Dead
                            } else if qs_menu::is_open(&self.qmenu) && vertical {
                                Mode::MenuScroll(self.qmenu.scroll)
                            } else if !vertical && self.shade_kind == ShadeKind::Quick && self.tile_pages() > 1 && t.y0 >= shade::QS_TILES && t.y0 < shade::QS_TILES + 5.0 * shade::QS_PITCH {
                                Mode::TilePage
                            } else if let (false, Some(Act::Card(id))) = (vertical, t.act.clone()) {
                                Mode::Card(id)
                            } else if vertical && in_list && self.notif_max() > 0.0 && keep_scroll {
                                Mode::NScroll(self.nscroll)
                            } else if vertical && dy < 0.0 {
                                Mode::ShadeDrag { p0: self.shade, y0: y }
                            } else {
                                Mode::Pending
                            }
                        }
                        Src::Recents => {
                            if !vertical {
                                Mode::RScroll(self.rscroll)
                            } else if let (true, Some(Act::Top(i) | Act::CloseCard(i))) = (dy < 0.0, t.act.clone()) {
                                match self.tops.get(i) {
                                    Some(tp) => {
                                        self.rlock_dy = dy;
                                        Mode::RClose(tp.id)
                                    }
                                    None => Mode::Dead,
                                }
                            } else {
                                Mode::Pending
                            }
                        }
                        Src::Gest => Mode::Gest,
                        Src::Popup => {
                            if vertical && dy < 0.0 {
                                Mode::PopupSwipe
                            } else {
                                Mode::Pending
                            }
                        }
                    }
                    };
                    // Направление не фиксируем навсегда: «чужое» (явная горизонталь, у шапки и
                    // карточки ещё и неверная сторона вертикали) мертвит жест, остальное ждёт.
                    let wrong_v = (t.src == Src::Bar && dy < 0.0) || (t.src == Src::Popup && dy > 0.0);
                    t.mode = if decided == Mode::Pending && axis_foreign(dx, dy, wrong_v) { Mode::Dead } else { decided };
                }
            }
            Mode::Gest => self.dirty |= D_GEST,
            _ => {}
        }
        match t.mode {
            Mode::Slider(a) => self.slide(a, x, now, false),
            Mode::ShadeDrag { p0, y0 } => {
                self.shade = shade_sheet::drag(p0, y - y0, h);
                self.dirty |= D_SHADE;
            }
            Mode::Card(id) => {
                self.card_dx = (id, dx);
                self.dirty |= D_SHADE;
            }
            Mode::TilePage => {
                self.tdx = dx;
                self.dirty |= D_SHADE;
            }
            Mode::NScroll(s0) => {
                self.nscroll = (s0 - dy).clamp(0.0, self.notif_max());
                self.dirty |= D_SHADE;
            }
            Mode::MenuScroll(s0) => {
                self.qmenu.scroll = (s0 - dy).clamp(0.0, qs_menu::max_scroll(self));
                self.dirty |= D_SHADE;
            }
            Mode::RScroll(s0) => {
                self.rscroll_sp = None;
                let mx = tasks::max_scroll(self.recent_order().len());
                self.rscroll = tasks::rubber(s0 - dx, mx);
                self.dirty |= D_RECENTS;
            }
            Mode::RClose(id) => {
                self.ranim.drag(id, tasks::drag_offset(dy - self.rlock_dy));
                self.dirty |= D_RECENTS;
            }
            Mode::HomePage => {
                self.page_dx = dx;
                if (self.page == 0 && dx > 0.0) || (self.page + 1 >= self.pages.len() && dx < 0.0) {
                    self.page_dx = dx * 0.35;
                }
                self.dirty |= D_HOME;
            }
            Mode::Arrange => {
                if let Some(mut d) = self.drag.take() {
                    let g = home_layout::geom(self.screen.0, self.screen.1);
                    arrange::move_to(&mut d, &g, self.page, self.order.len(), x, y);
                    self.drag = Some(d);
                    let w = self.screen.0;
                    let dir: i8 = if x < EDGE_ZONE { -1 } else if x > w - EDGE_ZONE { 1 } else { 0 };
                    self.edge_hold = match (dir, self.edge_hold) {
                        (0, _) => None,
                        (d, Some((o, since))) if o == d => Some((d, since)),
                        (d, _) => Some((d, now)),
                    };
                    self.dirty |= D_HOME;
                }
            }
            Mode::PopupSwipe => {
                self.popup_drag = dy.min(0.0);
                self.dirty |= D_POPUP;
            }
            _ => {}
        }
        self.touch = Some(t);
    }

    pub fn touch_cancel(&mut self) {
        if self.desk.tracking() {
            self.desk.pointer_cancel();
            self.flush_desk();
            self.dirty |= D_HOME;
        }
        if let Some(t) = self.touch.take() {
            self.pressed = None;
            self.card_dx = (0, 0.0);
            self.tdx = 0.0;
            self.rrelease_back(&t.mode, 0.0);
            self.drag = None;
            self.edge_hold = None;
            if self.page_dx != 0.0 && self.page_tw.is_none() {
                self.page_tw = Some(Tween::new(self.page_dx, 0.0, 0.2));
            }
            self.dirty |= D_ALL;
            if t.src == Src::Popup {
                self.popup_drag = 0.0;
                self.popup_hold = false;
                self.popup_until = Instant::now() + Duration::from_millis(1500);
            }
            // доводим анимации до устойчивого состояния
            if let Mode::ShadeDrag { p0, .. } = t.mode {
                let to = shade_sheet::release(p0, self.shade, 0.0);
                self.tween_shade_to(to);
                if to > 0.5 {
                    self.mark_shade_open();
                }
            } else if self.shade > 0.0 && self.shade_tw.is_none() {
                if self.shade > 0.5 {
                    self.tween_shade_to(1.0);
                    self.mark_shade_open();
                } else {
                    self.close_shade();
                }
            }
        }
    }

    pub fn touch_up(&mut self, id: i32, now: Instant) {
        if self.desk.owns(id) {
            self.desk.pointer_up(id, now);
            self.flush_desk();
            self.dirty |= D_HOME;
            return;
        }
        let Some(t) = self.touch.take() else { return };
        if t.id != id {
            self.touch = Some(t);
            return;
        }
        self.pressed = None;
        self.dirty |= D_HOME | D_SHADE | D_RECENTS;
        let (vy, _vx) = t.vel(now);
        let (dx, dy) = (t.x - t.x0, t.y - t.y0);
        match t.mode {
            Mode::Pending if t.slopped => self.popup_release(&t, now),
            Mode::Pending => self.tap(&t, now),
            Mode::Slider(a) => {
                self.slide(a, t.x, now, true);
            }
            Mode::Dead => {
                self.popup_release(&t, now);
            }
            Mode::PopupSwipe => {
                if dy < -24.0 || vy < -400.0 {
                    self.hide_popup();
                } else {
                    self.popup_drag = 0.0;
                    self.popup_release(&t, now);
                }
                self.dirty |= D_POPUP;
            }
            Mode::ShadeDrag { p0, .. } => {
                let to = shade_sheet::release(p0, self.shade, vy);
                self.tween_shade_fling(to, vy / self.screen.1);
                if to > 0.5 {
                    self.mark_shade_open();
                }
            }
            Mode::Card(cid) => {
                let w = self.screen.0 - 32.0;
                let cvx = t.vel(now).1;
                if dx.abs() > w * 0.4 || cvx.abs() > 900.0 {
                    notif::on_swipe(self, cid);
                    self.card_dx = (0, 0.0);
                } else if self.card_dx.0 == cid && self.card_dx.1 != 0.0 {
                    self.card_back = Some((cid, Tween::new(self.card_dx.1, 0.0, 0.18)));
                } else {
                    self.card_dx = (0, 0.0);
                }
            }
            Mode::NScroll(_) | Mode::MenuScroll(_) => {}
            Mode::TilePage => {
                let (_, vx) = t.vel(now);
                let w = self.screen.0;
                if (dx < -w * 0.2 || vx < -600.0) && self.tpage + 1 < self.tile_pages() {
                    self.tpage += 1;
                } else if (dx > w * 0.2 || vx > 600.0) && self.tpage > 0 {
                    self.tpage -= 1;
                }
                self.tdx = 0.0;
            }
            Mode::RScroll(_) => {
                let (_, vx) = t.vel(now);
                let n = self.recent_order().len();
                let to = tasks::snap_target(self.rscroll, -vx, n);
                // скорость броска продолжается пружиной (в dp/с вдоль прокрутки: палец вправо = прокрутка к новым)
                self.rscroll_sp = Some(tasks::Sp::new(self.rscroll, -vx, to, 22.0));
                self.dirty |= D_RECENTS;
            }
            Mode::RClose(id) => {
                let oy = tasks::drag_offset(dy - self.rlock_dy);
                match self.tops.iter().position(|tp| tp.id == id) {
                    Some(i) if tasks::close_enough(oy, vy) => self.start_close(i, oy, vy, 0.0),
                    _ => self.ranim.release_back(id, vy),
                }
                self.dirty |= D_RECENTS;
            }
            Mode::HomePage => {
                let wdt = self.screen.0;
                let (_, vx) = t.vel(now);
                let mut page = self.page;
                let mut from = self.page_dx;
                if (dx < -wdt * 0.18 || vx < -700.0) && self.page + 1 < self.pages.len() {
                    page += 1;
                    from = self.page_dx + wdt;
                } else if (dx > wdt * 0.18 || vx > 700.0) && self.page > 0 {
                    page -= 1;
                    from = self.page_dx - wdt;
                }
                self.page = page;
                self.page_dx = from;
                self.page_tw = Some(Tween::new(from, 0.0, 0.22));
                self.dirty |= D_HOME;
            }
            Mode::Arrange => {
                self.edge_hold = None;
                if let Some(d) = self.drag.take() {
                    if !d.moved {
                        // Долгое нажатие без перетаскивания: меню значка.
                        self.menu = Some(home_menu::menu_for(d.app, d.x0, d.y0, self.screen));
                    } else if arrange::commit(&mut self.order, &d) {
                        self.repage();
                        home_layout::persist(&self.apps, &self.order, &self.hidden);
                    }
                }
                self.dirty |= D_HOME;
            }
            Mode::Gest => {
                self.dirty |= D_GEST;
                // Палец увели с панели вверх — это не нажатие.
                let left_bar = t.y < self.screen.1 - GEST_H - SLOP;
                let end = if left_bar { gest::End::None } else { gest::end_tap(self.screen.0, t.x0, t.x, self.recents, t.app_open) };
                match end {
                    gest::End::Home => self.super_home(),
                    // Переключатель: задачи композитора открыты — закрыть (знает только он).
                    gest::End::Recents => self.toggle_recents(),
                    gest::End::CloseRecents => self.close_recents(),
                    gest::End::CloseApp => self.actions.push(Action::CloseActive),
                    gest::End::HideKeyboard => self.actions.push(Action::CompOverview(tasks::CompCmd::ToggleKeyboard)),
                    gest::End::None => {}
                }
            }
        }
    }

    fn popup_release(&mut self, t: &Touch, now: Instant) {
        if t.src == Src::Popup {
            self.popup_hold = false;
            self.popup_until = now + Duration::from_millis(1500);
        }
    }

    pub fn go_home(&mut self) {
        if self.has_tops {
            self.actions.push(Action::MinimizeAll);
        } else {
            self.actions.push(Action::ShowDesktop(true));
        }
        self.close_icon_menu();
    }

    /// Клавиша Super (и старые вызовы меню приложений от композитора): домой, закрыв шторку и задачи.
    pub fn super_home(&mut self) {
        self.go_home();
        self.go_page(0);
        self.close_shade();
        self.close_recents();
    }

    fn close_icon_menu(&mut self) {
        if self.menu.is_some() || self.about.is_some() {
            self.menu = None;
            self.about = None;
            self.dirty |= D_HOME;
        }
    }

    /// Листнуть стол на страницу `n` с анимацией.
    pub fn go_page(&mut self, n: usize) {
        let n = n.min(self.pages.len().saturating_sub(1));
        if n == self.page {
            return;
        }
        let w = self.screen.0;
        let dx = if n > self.page { w } else { -w };
        self.page = n;
        self.page_dx = dx;
        self.page_tw = Some(Tween::new(dx, 0.0, 0.25));
        self.dirty |= D_HOME;
    }

    /// Мгновенно завершить листание (кадры дампа).
    pub fn settle_page(&mut self) {
        self.page_dx = 0.0;
        self.page_tw = None;
        self.dirty |= D_HOME;
    }

    fn clamp_page(&mut self) {
        if self.pages.is_empty() {
            self.pages.push(vec![]);
        }
        if self.page >= self.pages.len() {
            self.page = self.pages.len() - 1;
        }
    }

    /// «Скрыть со стола»: приложение уходит с страниц и запоминается в списке скрытых.
    fn hide_menu_app(&mut self) {
        let Some(app) = self.menu.as_ref().map(|m| m.app) else { return };
        self.menu = None;
        if let Some(a) = self.apps.get(app) {
            if !self.hidden.contains(&a.id) {
                self.hidden.push(a.id.clone());
            }
        }
        self.order.retain(|&i| i != app);
        self.repage();
        home_layout::persist(&self.apps, &self.order, &self.hidden);
        self.dirty |= D_HOME;
    }

    fn launch_app(&mut self, i: usize) {
        self.menu = None;
        self.about = None;
        let (cx, cy) = self.icon_at(i);
        if let Some(app) = self.apps.get(i) {
            if let Some(ti) = launch::running(app, &self.tops).or_else(|| launch::running(app, &crate::prelaunch::warm_view(&self.tops))) {
                self.launch_app_id = Some(app.id.clone());
                self.actions.push(Action::ActivateTop(ti));
                if self.recents > 0.0 {
                    self.close_recents();
                }
                self.dirty |= D_HOME | D_RECENTS;
                return;
            }
            let pending = self.launch_pending.as_ref().is_some_and(|(id, t)| *id == app.id && t.elapsed() < LAUNCH_GUARD);
            let animating = self.launch.as_ref().is_some_and(|a| a.app == i);
            if pending || animating {
                return;
            }
        }
        self.launch = Some(launch::Anim::new(i, cx, cy));
        self.dirty |= D_HOME;
    }

    fn icon_at(&self, i: usize) -> (f32, f32) {
        let g = home_layout::geom(self.screen.0, self.screen.1);
        for s in home_layout::icons(&self.pages, self.page, self.page_dx, &g) {
            if s.app == i {
                return (s.cx, s.cy);
            }
        }
        (self.screen.0 / 2.0, self.screen.1 / 2.0)
    }

    /// Миниатюра окна `id` (уже в размере колодца, см. `tasks::well_px`). Принимается только пока открыт экран
    /// задач и окно ещё в списке; не больше `tasks::MAX_THUMBS` штук (бюджет памяти).
    /// Копия по `app_id` остаётся, чтобы смена порядка окон не теряла кадр.
    pub fn set_thumb(&mut self, id: u64, mut pm: tiny_skia::Pixmap) {
        if let Some(app) = self.tops.iter().find(|t| t.id == id).map(|t| t.app_id.clone()).filter(|s| !s.is_empty()) {
            if let Some(copy) = thumb_cap::clone_pm(&pm) {
                self.thumbs_by_id.insert(&app, copy);
            }
        }
        if !self.need_recents() || self.recents_closing() {
            return;
        }
        if !self.tops.iter().any(|t| t.id == id && !t.hidden) {
            return;
        }
        if !self.thumbs.contains_key(&id) && self.thumbs.len() >= tasks::MAX_THUMBS {
            return;
        }
        tasks::round_corners(&mut pm);
        self.thumbs.insert(id, tasks::Thumb { pm, born: Instant::now() });
        self.dirty |= D_RECENTS;
    }

    fn desk_wants(&self, src: Src) -> bool {
        src == Src::Home && self.desk.engaged() && !self.locked && self.shade < 0.5 && self.recents < 0.5
    }

    fn flush_desk(&mut self) {
        for e in self.desk.take_effects() {
            match e {
                desk_host::Effect::Launch(i) => self.launch_app(i),
                desk_host::Effect::Spawn(argv) => {
                    if let Some((cmd, args)) = argv.split_first() {
                        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                        sys::spawn(cmd, &refs);
                    }
                }
                desk_host::Effect::Settings => self.actions.push(Action::Settings),
                desk_host::Effect::Home => self.super_home(),
                desk_host::Effect::Recents => self.toggle_recents(),
            }
        }
    }

    pub fn desk_fd(&self) -> Option<i32> {
        self.desk.watch_fd()
    }

    /// Настройки сменили `desktop_mode`: переоткрыть стол без перезапуска оболочки.
    pub fn set_desktop_mode(&mut self, mode_pref: &str) {
        if self.desk.wants_mode(mode_pref) {
            self.desk = desk_host::Host::open(mode_pref, &self.apps);
            self.dirty |= D_ALL;
        }
    }

    pub fn desk_poll(&mut self) {
        if self.desk.poll_watch() {
            self.dirty |= D_HOME;
        }
    }

    pub fn desk_pose(&mut self, view: &str) {
        self.desk.pose(view);
        self.dirty |= D_HOME;
    }

    pub fn desk_right(&mut self, x: f32, y: f32) {
        self.desk.right(x, y, self.screen);
        self.flush_desk();
        self.dirty |= D_HOME;
    }

    /// Колесо. `ctrl` — масштаб живого стола. false, если стол в режиме Android.
    pub fn desk_wheel(&mut self, ctrl: bool, dy: f32) -> bool {
        if !self.desk.wheel(ctrl, dy) {
            return false;
        }
        self.flush_desk();
        self.dirty |= D_HOME;
        true
    }

    /// Хоткеи стола. Доставка с wl_keyboard не подключена: вызов есть для проверки логики.
    pub fn desk_key(&mut self, ctrl: bool, alt: bool, shift: bool, super_key: bool, key: &str) -> bool {
        if !self.desk.key(ctrl, alt, shift, super_key, key) {
            return false;
        }
        self.flush_desk();
        self.dirty |= D_HOME;
        true
    }

    /// Кадры (N9_VIEW): готовая миниатюра, уже «проявившаяся».
    pub fn demo_thumb(&mut self, id: u64, mut pm: tiny_skia::Pixmap) {
        tasks::round_corners(&mut pm);
        self.thumbs.insert(id, tasks::Thumb { pm, born: Instant::now() - Duration::from_secs(5) });
    }

    /// Кадры (N9_VIEW): карточка `slot` закрывается, прошло `ms` мс (палец отпущен на -30 dp со скоростью -600 dp/с).
    pub fn demo_closing(&mut self, slot: usize, ms: u64) {
        let ord = self.recent_order();
        let Some(&i) = ord.get(slot) else { return };
        self.start_close(i, -30.0, -600.0, 0.0);
        let mut left = ms as f32 / 1000.0;
        while left > 0.0 {
            let dt = left.min(1.0 / 60.0);
            self.update_recents_dt(dt);
            left -= dt;
        }
    }

    fn rrelease_back(&mut self, m: &Mode, vy: f32) {
        if let Mode::RClose(id) = m {
            self.ranim.release_back(*id, vy);
        }
    }

    fn recents_closing(&self) -> bool {
        self.recents_tw.map(|t| t.to == 0.0).unwrap_or(false)
    }

    fn tap(&mut self, t: &Touch, _now: Instant) {
        match (t.src, t.act.clone()) {
            (Src::Home, Some(Act::App(i))) => self.launch_app(i),
            (Src::Home, Some(Act::MenuOpen)) => {
                if let Some(app) = self.menu.as_ref().map(|m| m.app) {
                    self.launch_app(app);
                }
            }
            (Src::Home, Some(Act::MenuHide)) => self.hide_menu_app(),
            (Src::Home, Some(Act::MenuAbout)) => {
                self.about = self.menu.as_ref().map(|m| m.app);
                self.menu = None;
                self.dirty |= D_HOME;
            }
            (Src::Home, Some(Act::AboutClose | Act::Dismiss)) => {
                self.menu = None;
                self.about = None;
                self.dirty |= D_HOME;
            }
            (Src::Home, Some(Act::Page(n))) => {
                self.go_page(n);
            }
            (Src::Popup, _) => {
                if let Some(n) = &self.popup {
                    self.actions.push(Action::NotifInvoke(n.id, "default".into()));
                }
                self.popup_hold = false;
                self.hide_popup();
            }
            (Src::Shade, act) => {
                if self.power_t > 0.5 || self.hdr.confirm != shade_header::Confirm::None {
                    shade_header::on_power_tap(self, act);
                    return;
                }
                if let Some(ref a) = act {
                    if shade::on_act(self, a) {
                        return;
                    }
                }
                match act {
                    Some(Act::Tile(k)) => shade::on_tile(self, k),
                    Some(Act::TileDetail(k)) => {
                        if let Some(pg) = k.detail() {
                            self.actions.push(Action::Detail(pg));
                            self.close_shade();
                        }
                    }
                    Some(Act::Page(n)) => {
                        self.tpage = n.min(self.tile_pages() - 1);
                        self.dirty |= D_SHADE;
                    }
                    Some(Act::PowerBtn) => self.set_power(true),
                    Some(Act::SettingsBtn) => {
                        self.actions.push(Action::Settings);
                        self.close_shade();
                    }
                    Some(Act::ClearNotifs) | Some(Act::Card(_)) => {}
                    None => self.close_shade(),
                    _ => {}
                }
            }
            (Src::Recents, Some(Act::Top(i))) => {
                self.actions.push(Action::ActivateTop(i));
                self.close_recents();
            }
            (Src::Recents, Some(Act::CloseCard(i))) => self.start_close(i, 0.0, 0.0, 0.0),
            (Src::Recents, Some(Act::ClearTops)) => {
                let ord = self.recent_order();
                for (n, &i) in ord.iter().enumerate() {
                    self.start_close(i, 0.0, 0.0, n as f32 * tasks::STAGGER_S);
                }
            }
            (Src::Recents, _) => self.close_recents(),
            _ => {}
        }
    }

    // ---------- отрисовка ----------
    pub fn draw_home(&mut self, cv: &mut Cv) {
        // Обои ещё на CPU: запомнить чернила бара до выгрузки в GPU.
        let _ = bar_color(self);
        home::draw(self, cv);
    }

    pub fn draw_bar(&mut self, cv: &mut Cv) {
        let ink = bar_color(self);
        let landscape = self.screen.0 > self.screen.1;
        let Shell { r, st, time, notifs, .. } = self;
        let m = bar_model(st, time, notifs);
        crate::statusbar::draw(cv, &mut r.fonts, &m, ink, landscape);
    }

    pub fn draw_gest(&mut self, cv: &mut Cv) {
        let pressed = self
            .touch
            .as_ref()
            .filter(|t| t.src == Src::Gest)
            .and_then(|t| gest::button_at(self.screen.0, t.x0).filter(|b| gest::button_at(self.screen.0, t.x) == Some(*b)));
        gest::draw(cv, pressed, self.closable());
    }

    /// Heads-up карточка в поверхности w × POP_H.
    pub fn draw_popup(&mut self, cv: &mut Cv) {
        let Shell { r, popup, popup_p, popup_drag, .. } = self;
        let Some(n) = popup else { return };
        let w = cv.w();
        let p = *popup_p;
        let oy = -(1.0 - p) * POP_H + *popup_drag;
        let a = (p * (1.0 + *popup_drag / 120.0)).clamp(0.0, 1.0);
        let (x, y, cw, ch) = (8.0, 8.0 + oy, w - 16.0, POP_H - 16.0);
        // мягкая тень
        cv.rr(x, y + 3.0, cw, ch, 24.0, BLACK, 0.25 * a);
        cv.rr(x, y, cw, ch, 24.0, TILE_OFF, a);
        cv.circle(x + 28.0, y + 28.0, 14.0, PRIMARY, a);
        if let Some(ip) = r.icons.path(&n.icon) {
            cv.app_icon_c(&ip, x + 28.0, y + 28.0, 18.0, a);
        } else {
            let l: String = n.app.chars().next().unwrap_or('?').to_uppercase().collect();
            cv.txt_c(&mut r.fonts.med, x + 28.0, y + 28.0, 13.0, &l, ON_PRIMARY, a);
        }
        cv.txt_fit(&mut r.fonts.reg, x + 52.0, y + 20.0, 12.0, &n.app, cw - 120.0, TEXT2, a);
        cv.txt_r(&mut r.fonts.reg, x + cw - 16.0, y + 20.0, 12.0, &notif::ago(n.ts_ms), TEXT2, a);
        cv.txt_fit(&mut r.fonts.med, x + 52.0, y + 43.0, 14.0, &n.summary, cw - 68.0, TEXT, a);
        cv.txt_fit(&mut r.fonts.reg, x + 52.0, y + 63.0, 13.0, &n.body, cw - 68.0, TEXT2, a);
        // ручка «смахни вверх»
        cv.pill(w / 2.0 - 16.0, y + ch - 6.0, 32.0, 3.0, TEXT2, 0.45 * a);
    }

    pub fn draw_osd(&mut self, cv: &mut Cv) {
        let Shell { r, osd, st, .. } = self;
        let Some((kind, v, start)) = osd else { return };
        let age = Instant::now().saturating_duration_since(*start).as_millis() as u32;
        crate::osd::draw(cv, &mut r.fonts, kind, *v, st.muted, crate::osd::alpha(age));
    }

    pub fn draw_shade(&mut self, cv: &mut Cv) {
        shade::draw(self, cv);
    }

    pub fn draw_recents(&mut self, cv: &mut Cv) {
        tasks::draw(self, cv);
    }
}

const RC_W: f32 = 240.0;

fn bat_icon(s: &Status) -> &'static str {
    if s.charging {
        return "battery_charging_full";
    }
    match s.battery {
        ..=0 => "battery_alert",
        1..=14 => "battery_1_bar",
        15..=28 => "battery_2_bar",
        29..=42 => "battery_3_bar",
        43..=57 => "battery_4_bar",
        58..=71 => "battery_5_bar",
        72..=90 => "battery_6_bar",
        _ => "battery_full",
    }
}

/// Когда будить цикл ради плашки: 16 мс на входе и уходе, иначе конец удержания.
fn osd_wake(start: Instant) -> Instant {
    let age = Instant::now().saturating_duration_since(start).as_millis() as u32;
    let hold_end = osd::IN_MS + osd::HOLD_MS;
    let total = hold_end + osd::OUT_MS;
    if age < osd::IN_MS || (age >= hold_end && age < total) {
        Instant::now() + Duration::from_millis(16)
    } else if age < hold_end {
        start + Duration::from_millis(hold_end as u64)
    } else {
        Instant::now()
    }
}

const BAR_INK_DARK: Rgb = [0x23, 0x26, 0x29];

/// Цвет глифов статус-бара. Раскладку не меняет.
fn bar_color(shell: &mut Shell) -> Rgb {
    if let Ok(v) = std::env::var("N9_BAR_INK") {
        match v.as_str() {
            "dark" => return BAR_INK_DARK,
            "light" => return WHITE,
            _ => {}
        }
    }
    if shell.wall.is_some() {
        let ink = wall_ink(shell.wall.as_ref().unwrap());
        shell.bar_ink = ink;
        return ink;
    }
    if shell.wall_gpu.is_some() {
        return shell.bar_ink;
    }
    // Обоев нет — светлый стол, тёмные чернила.
    BAR_INK_DARK
}

/// Средняя яркость верхней полосы: края, без центра под каплю.
fn wall_ink(pm: &tiny_skia::Pixmap) -> Rgb {
    let (w, h) = (pm.width(), pm.height());
    if w == 0 || h == 0 {
        return BAR_INK_DARK;
    }
    let band = h.min(24);
    let data = pm.data();
    let fracs = [0.06f32, 0.12, 0.20, 0.80, 0.88, 0.94];
    let step = if band > 8 { 4 } else { 1 };
    let mut sum = 0.0f32;
    let mut n = 0.0f32;
    for y in (0..band).step_by(step) {
        for f in fracs {
            let x = ((w as f32) * f) as u32;
            let x = x.min(w - 1);
            let i = ((y * w + x) * 4) as usize;
            if i + 3 >= data.len() {
                continue;
            }
            let a = data[i + 3];
            if a == 0 {
                continue;
            }
            // straight RGB: у tiny-skia байты premultiplied
            let (r, g, b) = if a == 255 {
                (data[i], data[i + 1], data[i + 2])
            } else {
                (
                    ((data[i] as u16 * 255) / a as u16) as u8,
                    ((data[i + 1] as u16 * 255) / a as u16) as u8,
                    ((data[i + 2] as u16 * 255) / a as u16) as u8,
                )
            };
            sum += (r as f32 + g as f32 + b as f32) / (3.0 * 255.0);
            n += 1.0;
        }
    }
    if n == 0.0 || sum / n > 0.62 { BAR_INK_DARK } else { WHITE }
}

fn rat_from_env() -> crate::status_model::Rat {
    match std::env::var("N9_RAT").unwrap_or_default().as_str() {
        "5G" | "nr" | "NR" => crate::status_model::Rat::Nr,
        "3G" => crate::status_model::Rat::G3,
        "2G" => crate::status_model::Rat::G2,
        "off" => crate::status_model::Rat::Off,
        "4G" | "4g" | "LTE" | "lte" => crate::status_model::Rat::Lte,
        _ => crate::status_model::Rat::Lte,
    }
}

/// Снимок для статус-бара. Живой тип сети и будильник — из status_model::live_overlay
/// (на N9_DUMP не зовёт mmcli: тип из N9_RAT, будильник из N9_ALARM=1).
fn bar_model(st: &Status, time: &str, notifs: &[Notif]) -> crate::status_model::BarModel {
    use crate::status_model::{BarModel, Rat};
    let live = crate::status_model::live_overlay();
    let (operator, rat, signal) = if let Some((op, rat, sig)) = live.radio {
        (op, rat, sig)
    } else if st.wwan {
        let rat = if std::env::var_os("N9_DUMP").is_some() { rat_from_env() } else { Rat::Unknown };
        let op = crate::status_model::clean_operator(&st.operator);
        (op, rat, st.signal.clamp(0, 4) as u8)
    } else {
        (String::new(), Rat::Off, 0)
    };
    let operator = crate::status_model::clean_operator(&operator);
    let apps: Vec<&str> = notifs.iter().map(|n| n.app.as_str()).collect();
    BarModel {
        time: time.to_string(),
        operator,
        rat,
        signal,
        wifi_on: st.wifi,
        wifi_bars: st.wifi_sig.clamp(0, 4) as u8,
        wifi_associated: !st.wifi_ssid.is_empty(),
        bt: st.bt,
        battery_pct: st.battery,
        charging: st.charging,
        silent: st.muted || std::env::var("N9_SILENT").ok().as_deref() == Some("1"),
        alarm: live.alarm,
        notif_icons: crate::status_model::notif_icon_names(&apps),
        notif_count: notif_act::badge_count(notifs.len()),
    }
}

/// Строка значков статуса в шапке шторки (L2). Статус-бар экрана рисует statusbar.rs.
fn status_row(cv: &mut Cv, r: &mut Res, st: &Status, rx: f32, cy: f32, col: Rgb) {
    let mut x = rx;
    if st.battery >= 0 {
        let t = format!("{}%", st.battery);
        let tw = cv.txt_w(&mut r.fonts.med, 12.5, &t);
        cv.txt(&mut r.fonts.med, x - tw, cy, 12.5, &t, col, 1.0);
        x -= tw + 3.0;
    }
    cv.ico(&mut r.fonts, bat_icon(st), x - 9.0, cy, 20.0, col, 1.0);
    x -= 24.0;
    let sig = if !st.wwan { "signal_cellular_off" } else {
        match st.signal { 0 => "signal_cellular_0_bar", 1 => "signal_cellular_alt_1_bar", 2 => "signal_cellular_alt_2_bar", _ => "signal_cellular_alt" }
    };
    cv.ico(&mut r.fonts, sig, x - 8.0, cy, 18.0, col, 1.0);
    x -= 22.0;
    if st.wifi {
        let ic = match st.wifi_sig { 0 | 1 => "wifi_1_bar", 2 => "wifi_2_bar", _ => "wifi" };
        cv.ico(&mut r.fonts, ic, x - 8.0, cy, 18.0, col, if st.wifi_ssid.is_empty() { 0.5 } else { 1.0 });
        x -= 22.0;
    }
    if st.bt {
        cv.ico(&mut r.fonts, "bluetooth", x - 7.0, cy, 16.0, col, 1.0);
    }
}

fn hash(s: &str) -> u32 {
    s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

const LETTER_BG: [Rgb; 6] = [[0xa8, 0xc7, 0xfa], [0xc2, 0xe7, 0xff], [0xb7, 0xf0, 0xc5], [0xff, 0xd8, 0xe4], [0xff, 0xe0, 0xb2], [0xe0, 0xc2, 0xff]];

/// Значок приложения в круглой тональной подложке. `scale` — отклик нажатия и анимация запуска.
pub(crate) fn draw_app_s(cv: &mut Cv, r: &mut Res, app: &App, cx: f32, cy: f32, d: f32, pressed: bool, alpha: f32, scale: f32) {
    let d = d * scale.clamp(0.5, 2.4);
    let rad = d / 2.0;
    if let Some(ip) = r.icons.path(&app.icon) {
        cv.app_icon_c(&ip, cx, cy, d * 0.86, alpha);
    } else {
        let bg = LETTER_BG[(hash(&app.name) % 6) as usize];
        cv.circle(cx, cy, rad, bg, alpha);
        let l: String = app.name.chars().next().unwrap_or('?').to_uppercase().collect();
        cv.txt_c(&mut r.fonts.med, cx, cy, d * 0.44, &l, [0x1b, 0x1b, 0x1f], alpha);
    }
    if pressed {
        cv.circle(cx, cy, rad + 2.0, WHITE, 0.22);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// B1: «Домой» не сворачивает окно звонка/будильника и уже свёрнутые окна.
    #[test]
    fn minimize_all_spares_callui_alarm_and_minimized() {
        let top = |app_id: &str, minimized: bool| Top { app_id: app_id.into(), minimized, ..Default::default() };
        assert!(minimize_all_takes(&top("org.kde.dolphin", false)));
        assert!(!minimize_all_takes(&top("org.kde.dolphin", true)));
        assert!(!minimize_all_takes(&top("n9-callui", false)));
        assert!(!minimize_all_takes(&top("n9-alarm", false)));
    }

    fn rects_hit(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    }

    #[test]
    fn osd_rect_clear_of_clock_and_date() {
        // Часы 48 sp и дата 16 sp стола: полосы по всей ширине.
        for (sw, sh) in [(393.0, 816.0), (393.0, 851.0), (360.0, 640.0), (480.0, 1000.0)] {
            let g = home_layout::geom(sw, sh);
            let clock = [0.0, g.clock_cy - 30.0, sw, 60.0];
            let date = [0.0, g.date_cy - 12.0, sw, 24.0];
            let r = osd::rect(sw, sh, GEST_H);
            assert!(!rects_hit(r, clock), "OSD наезжает на часы {sw}x{sh}: {r:?}");
            assert!(!rects_hit(r, date), "OSD наезжает на дату {sw}x{sh}: {r:?}");
            assert!(r[1] > BAR_H && r[1] + r[3] <= sh - GEST_H, "вне экрана: {r:?}");
        }
    }

    fn shell() -> Shell {
        let mut s = Shell::new(vec![], &Config::default());
        s.screen = (393.0, 816.0);
        s
    }
    fn notif() -> Notif {
        Notif { id: 7, app: "Сообщения".into(), icon: String::new(), summary: "Анна".into(), body: "Привет".into(), ts_ms: 0 }
    }
    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    #[test]
    fn popup_shown_then_autohides_after_4s() {
        let (mut s, t0) = (shell(), Instant::now());
        assert!(s.show_popup(notif(), t0));
        s.update(ms(t0, 300));
        assert!((s.popup_p - 1.0).abs() < 1e-3 && s.popup.is_some());
        s.update(ms(t0, 3900));
        assert!(!s.popup_closing);
        s.update(ms(t0, 4100));
        assert!(s.popup_closing);
        s.update(ms(t0, 4400));
        assert!(s.popup.is_none());
        // Дедлайн для цикла событий задан, пока карточка видна
        s.show_popup(notif(), t0);
        assert!(s.next_deadline().is_some());
    }
    #[test]
    fn popup_suppressed_on_dnd_and_lock() {
        let (mut s, t0) = (shell(), Instant::now());
        s.dnd = true;
        assert!(!s.show_popup(notif(), t0) && s.popup.is_none());
        s.dnd = false;
        s.locked = true;
        assert!(!s.show_popup(notif(), t0) && s.popup.is_none());
    }
    #[test]
    fn popup_tap_invokes_default() {
        let (mut s, t0) = (shell(), Instant::now());
        s.show_popup(notif(), t0);
        s.update(ms(t0, 300));
        s.touch_down(Src::Popup, 0, 100.0, 40.0, ms(t0, 400), false);
        s.touch_up(0, ms(t0, 450));
        let acts = s.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::NotifInvoke(7, x) if x == "default")), "{acts:?}");
        assert!(s.popup_closing);
    }
    #[test]
    fn popup_swipe_up_hides_without_invoke() {
        let (mut s, t0) = (shell(), Instant::now());
        s.show_popup(notif(), t0);
        s.update(ms(t0, 300));
        s.touch_down(Src::Popup, 0, 100.0, 60.0, ms(t0, 400), false);
        s.touch_move(0, 100.0, 40.0, ms(t0, 420));
        s.touch_move(0, 100.0, 15.0, ms(t0, 440));
        assert!(s.popup_drag < -20.0);
        s.touch_up(0, ms(t0, 460));
        assert!(s.popup_closing);
        assert!(s.take_actions().iter().all(|a| !matches!(a, Action::NotifInvoke(..))));
    }
    #[test]
    fn popup_short_drag_returns_and_holds_timer() {
        let (mut s, t0) = (shell(), Instant::now());
        s.show_popup(notif(), t0);
        s.update(ms(t0, 300));
        s.touch_down(Src::Popup, 0, 100.0, 60.0, ms(t0, 400), false);
        s.touch_move(0, 100.0, 50.0, ms(t0, 900));
        s.update(ms(t0, 5000)); // палец на карточке — таймер стоит
        assert!(!s.popup_closing);
        s.touch_up(0, ms(t0, 5100));
        assert!(!s.popup_closing && s.popup_drag == 0.0);
        s.update(ms(t0, 6700));
        assert!(s.popup_closing);
    }
    #[test]
    fn popup_horizontal_swipe_does_nothing() {
        let (mut s, t0) = (shell(), Instant::now());
        s.show_popup(notif(), t0);
        s.update(ms(t0, 300));
        s.touch_down(Src::Popup, 0, 100.0, 40.0, ms(t0, 400), false);
        s.touch_move(0, 200.0, 41.0, ms(t0, 420));
        s.touch_up(0, ms(t0, 440));
        assert!(s.take_actions().iter().all(|a| !matches!(a, Action::NotifInvoke(..))));
        assert!(!s.popup_closing);
    }

    fn swipe_up(s: &mut Shell, t0: Instant, total: f32, steps: u64, step_ms: u64) {
        s.touch_down(Src::Home, 0, 200.0, 600.0, t0, false);
        for i in 1..=steps {
            let y = 600.0 - total * i as f32 / steps as f32;
            s.touch_move(0, 200.0, y, ms(t0, step_ms * i));
        }
    }
    #[test]
    fn swipe_down_from_bar_opens_shade_in_one_stage() {
        let (mut s, t0) = (shell(), Instant::now());
        s.touch_down(Src::Bar, 0, 200.0, 5.0, t0, false);
        for i in 1..=6u64 {
            s.touch_move(0, 200.0, 5.0 + 60.0 * i as f32, ms(t0, 10 * i));
        }
        s.touch_up(0, ms(t0, 70));
        assert_eq!(s.shade_tw.map(|t| t.to), Some(1.0));
    }

    #[test]
    fn shade_follows_finger_one_to_one() {
        let (mut s, t0) = (shell(), Instant::now());
        let h = s.screen.1;
        s.touch_down(Src::Bar, 0, 200.0, 5.0, t0, false);
        for i in 1..=4u64 {
            s.touch_move(0, 200.0, 5.0 + 50.0 * i as f32, ms(t0, 100 * i));
        }
        assert!((s.shade - 200.0 / h).abs() < 0.01, "shade={}", s.shade);
    }

    #[test]
    fn short_pull_snaps_back_closed() {
        let (mut s, t0) = (shell(), Instant::now());
        s.touch_down(Src::Bar, 0, 200.0, 5.0, t0, false);
        for i in 1..=3u64 {
            s.touch_move(0, 200.0, 5.0 + 20.0 * i as f32, ms(t0, 200 * i));
        }
        s.touch_up(0, ms(t0, 1000));
        assert_eq!(s.shade_tw.map(|t| t.to), Some(0.0));
    }

    #[test]
    fn swipe_up_on_open_shade_closes_it() {
        let (mut s, t0) = (shell(), Instant::now());
        s.shade = 1.0;
        s.touch_down(Src::Shade, 0, 200.0, 460.0, t0, false);
        for i in 1..=5u64 {
            s.touch_move(0, 200.0, 460.0 - 80.0 * i as f32, ms(t0, 10 * i));
        }
        s.touch_up(0, ms(t0, 55));
        assert_eq!(s.shade_tw.map(|t| t.to), Some(0.0));
    }

    #[test]
    fn swipe_down_on_open_shade_does_nothing() {
        let (mut s, t0) = (shell(), Instant::now());
        s.shade = 1.0;
        s.touch_down(Src::Shade, 0, 200.0, 200.0, t0, false);
        for i in 1..=5u64 {
            s.touch_move(0, 200.0, 200.0 + 50.0 * i as f32, ms(t0, 16 * i));
        }
        s.touch_up(0, ms(t0, 90));
        assert_eq!(s.shade, 1.0);
        assert!(s.shade_tw.is_none());
    }

    #[test]
    fn bar_ink_follows_wall_luma() {
        let prev = std::env::var("N9_BAR_INK").ok();
        std::env::remove_var("N9_BAR_INK");
        let mut s = shell();
        let mut white = tiny_skia::Pixmap::new(16, 32).unwrap();
        white.fill(tiny_skia::Color::WHITE);
        s.wall = Some(white);
        assert_eq!(bar_color(&mut s), [0x23, 0x26, 0x29]);
        let mut black = tiny_skia::Pixmap::new(16, 32).unwrap();
        black.fill(tiny_skia::Color::BLACK);
        s.wall = Some(black);
        assert_eq!(bar_color(&mut s), WHITE);
        s.wall = None;
        s.wall_gpu = Some((16, 32));
        assert_eq!(bar_color(&mut s), WHITE, "цвет обоев уже посчитан");
        s.wall_gpu = None;
        assert_eq!(bar_color(&mut s), [0x23, 0x26, 0x29]);
        if let Some(v) = prev {
            std::env::set_var("N9_BAR_INK", v);
        }
    }

    fn one_app(id: &str, exec: &str, name: &str) -> App {
        crate::apps::parse_desktop(&format!("[Desktop Entry]\nType=Application\nExec={exec}\nName={name}\n"), id).unwrap()
    }

    #[test]
    fn second_tap_activates_running_window() {
        let mut s = Shell::new(vec![one_app("firefox", "/usr/bin/firefox %u", "Firefox")], &Config::default());
        s.tops.push(Top { title: "Firefox".into(), app_id: "firefox".into(), minimized: true, ..Default::default() });
        s.has_tops = true;
        s.launch_app(0);
        let acts = s.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::ActivateTop(0))), "{acts:?}");
        assert!(acts.iter().all(|a| !matches!(a, Action::Launch(_))));
        assert!(s.launch.is_none());
    }

    #[test]
    fn splash_until_window_or_timeout() {
        let mut s = Shell::new(vec![one_app("kalk", "kalk", "Калькулятор")], &Config::default());
        let t0 = Instant::now();
        s.launch_app(0);
        s.update(t0 + Duration::from_millis(300));
        assert!(s.splash.is_some(), "после запуска — заставка");
        assert!(s.anim_mask() & D_HOME != 0, "заставка анимируется");
        s.update(t0 + Duration::from_millis(1000));
        assert!(s.splash.is_some(), "окна ещё нет");
        s.tops.push(Top { id: 1, seq: 1, app_id: "kalk".into(), activated: true, ..Default::default() });
        s.update(t0 + Duration::from_millis(1500));
        assert!(s.splash.is_none(), "окно появилось — заставки нет");
        // Окно так и не появилось: снимается по сроку.
        let mut s = Shell::new(vec![one_app("kalk", "kalk", "Калькулятор")], &Config::default());
        s.launch_app(0);
        s.update(t0 + Duration::from_millis(300));
        assert!(s.splash.is_some());
        s.update(t0 + Duration::from_millis(300) + SPLASH_MAX + Duration::from_millis(10));
        assert!(s.splash.is_none());
    }

    #[test]
    fn launch_anim_then_action_with_app_id() {
        let mut s = Shell::new(vec![one_app("kalk", "kalk", "Калькулятор")], &Config::default());
        s.launch_app(0);
        assert!(s.launch.is_some());
        assert!(s.take_actions().is_empty());
        s.update(Instant::now() + Duration::from_millis(300));
        let acts = s.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::Launch(x) if x == "kalk")), "{acts:?}");
        assert_eq!(s.launch_app_id.as_deref(), Some("kalk"));
    }

    #[test]
    fn repeated_taps_launch_once_until_window() {
        let mut s = Shell::new(vec![one_app("org.kde.kweather", "kweather", "Погода")], &Config::default());
        let mut launches = 0;
        let t0 = Instant::now();
        for k in 0..7u64 {
            s.launch_app(0);
            s.update(t0 + Duration::from_millis(300 + k * 50));
            launches += s.take_actions().iter().filter(|a| matches!(a, Action::Launch(_))).count();
        }
        assert_eq!(launches, 1, "семь тапов до появления окна — один процесс");
        // окно появилось — тап активирует его, не запускает
        s.tops.push(Top { title: "Погода".into(), app_id: "org.kde.kweather".into(), minimized: true, ..Default::default() });
        s.has_tops = true;
        s.launch_app(0);
        assert!(s.take_actions().iter().all(|a| !matches!(a, Action::Launch(_))));
    }

    #[test]
    fn launch_guard_expires() {
        let mut s = Shell::new(vec![one_app("kalk", "kalk", "Калькулятор")], &Config::default());
        s.launch_pending = Some(("kalk".into(), Instant::now() - LAUNCH_GUARD - Duration::from_millis(1)));
        s.launch_app(0);
        assert!(s.launch.is_some(), "окно так и не появилось — после паузы можно запустить снова");
    }

    #[test]
    fn long_press_home_starts_rearrange() {
        let mut s = Shell::new(vec![one_app("kalk", "kalk", "Калькулятор")], &Config::default());
        assert_eq!(s.order, vec![0]);
        s.hits_home.push(Hit { x: 0.0, y: 300.0, w: 90.0, h: 110.0, act: Act::App(0) });
        let t0 = Instant::now();
        s.touch_down(Src::Home, 0, 40.0, 340.0, t0, false);
        s.update(ms(t0, 500));
        assert!(s.drag.is_some());
        assert!(s.take_actions().is_empty());
    }

    #[test]
    fn nav_buttons_close_and_home() {
        let (mut s, t0) = (shell(), Instant::now());
        let w = s.screen.0;
        // «Закрыть» при открытом окне.
        s.touch_down(Src::Gest, 0, w - 90.0, 20.0, t0, true);
        s.touch_up(0, ms(t0, 60));
        assert!(s.take_actions().iter().any(|a| matches!(a, Action::CloseActive)));
        // Уехал с «Закрыть» на «Домой» — ничего.
        s.touch_down(Src::Gest, 0, w - 90.0, 20.0, ms(t0, 200), true);
        s.touch_move(0, w / 2.0, 20.0, ms(t0, 240));
        s.touch_up(0, ms(t0, 260));
        assert!(!s.take_actions().iter().any(|a| matches!(a, Action::CloseActive | Action::Back)));
        // «Домой».
        s.touch_down(Src::Gest, 0, w / 2.0, 20.0, ms(t0, 400), true);
        s.touch_up(0, ms(t0, 450));
        assert!(s.take_actions().iter().any(|a| matches!(a, Action::MinimizeAll | Action::ShowDesktop(true))));
    }

    #[test]
    fn horizontal_swipe_changes_home_page() {
        let mut apps = vec![];
        for i in 0..40 {
            apps.push(one_app(&format!("a{i}"), &format!("a{i}"), &format!("Приложение {i}")));
        }
        let mut s = Shell::new(apps, &Config::default());
        assert!(s.pages.len() >= 2, "{}", s.pages.len());
        let (t0, w) = (Instant::now(), s.screen.0);
        s.touch_down(Src::Home, 0, w * 0.8, 400.0, t0, false);
        s.touch_move(0, w * 0.2, 404.0, ms(t0, 40));
        s.touch_up(0, ms(t0, 60));
        assert_eq!(s.page, 1);
    }

    #[test]
    fn desk_key_idle_on_android() {
        let mut s = shell();
        assert!(!s.desk_key(true, false, false, false, "c"));
        assert!(s.desk_fd().is_none());
    }

    #[test]
    fn set_thumb_keeps_app_id_copy() {
        let mut s = shell();
        s.recents = 1.0;
        s.tops.push(Top { id: 7, seq: 1, title: "Firefox".into(), app_id: "firefox".into(), ..Default::default() });
        s.set_thumb(7, tiny_skia::Pixmap::new(8, 8).unwrap());
        assert!(s.thumbs.contains_key(&7));
        assert!(s.thumbs_by_id.get("firefox").is_some());
    }

    // ---------- C24: жесты ----------
    fn mv(s: &mut Shell, t0: Instant, ms_: u64, x: f32, y: f32) {
        s.touch_move(0, x, y, ms(t0, ms_));
    }

    #[test]
    fn shade_from_bar_recovers_after_sideways_wobble() {
        let (mut s, t0) = (shell(), Instant::now());
        s.touch_down(Src::Bar, 0, 100.0, 5.0, t0, false);
        // старт почти вбок: 12 dp по x, 2 dp по y -- раньше это был вечный Dead
        mv(&mut s, t0, 10, 112.0, 7.0);
        assert!(!matches!(s.touch.as_ref().unwrap().mode, Mode::Dead), "ещё не чужое");
        for i in 1..=6u64 {
            mv(&mut s, t0, 10 + 10 * i, 112.0, 7.0 + 30.0 * i as f32);
        }
        assert!(matches!(s.touch.as_ref().unwrap().mode, Mode::ShadeDrag { .. }));
        assert!(s.shade > 0.15);
    }

    #[test]
    fn clear_horizontal_still_kills_bar_gesture_and_release_is_not_a_tap() {
        let (mut s, t0) = (shell(), Instant::now());
        s.touch_down(Src::Bar, 0, 100.0, 5.0, t0, false);
        mv(&mut s, t0, 10, 112.0, 6.0);
        mv(&mut s, t0, 20, 140.0, 8.0);
        assert!(matches!(s.touch.as_ref().unwrap().mode, Mode::Dead));
        s.touch_up(0, ms(t0, 30));
        assert!(s.shade_tw.is_none() && s.shade == 0.0);
    }

    #[test]
    fn undecided_diagonal_release_is_not_a_tap() {
        let (mut s, t0) = (shell(), Instant::now());
        s.show_popup(notif(), t0);
        s.update(ms(t0, 300));
        s.touch_down(Src::Popup, 0, 100.0, 40.0, ms(t0, 400), false);
        s.touch_move(0, 109.0, 49.0, ms(t0, 420)); // диагональ, ось не ясна
        s.touch_up(0, ms(t0, 440));
        assert!(s.take_actions().iter().all(|a| !matches!(a, Action::NotifInvoke(..))));
    }

    #[test]
    fn axis_foreign_rules() {
        assert!(!axis_foreign(20.0, 5.0, false), "короче DEAD_MIN");
        assert!(axis_foreign(30.0, 10.0, false));
        assert!(!axis_foreign(30.0, 20.0, false), "не вдвое");
        assert!(axis_foreign(5.0, -30.0, true));
        assert!(!axis_foreign(5.0, -30.0, false));
    }

    #[test]
    fn fling_tween_starts_with_finger_velocity_and_stays_in_range() {
        let tw = Tween::fling(0.2, 1.0, 0.28, 3.0);
        let t0 = tw.start;
        let a = tw.at(t0);
        let b = tw.at(t0 + Duration::from_millis(10));
        assert!((a - 0.2).abs() < 1e-5);
        assert!(((b - a) / 0.01 - 3.0).abs() < 0.6, "наклон ~ v0: {}", (b - a) / 0.01);
        for i in 0..=40u64 {
            let v = tw.at(t0 + Duration::from_millis(i * 8));
            assert!((0.2..=1.0).contains(&v));
        }
        assert!((tw.at(t0 + Duration::from_secs(1)) - 1.0).abs() < 1e-6);
        // скорость против цели -- обычный твин
        assert_eq!(Tween::fling(0.2, 1.0, 0.28, -3.0).v0, 0.0);
    }

    #[test]
    fn shade_release_thresholds_and_fling_velocity() {
        assert_eq!(shade_sheet::release(0.0, 0.27, 0.0), 1.0);
        assert_eq!(shade_sheet::release(0.0, 0.2, 0.0), 0.0);
        assert_eq!(shade_sheet::release(0.0, 0.05, 400.0), 1.0);
        assert_eq!(shade_sheet::release(1.0, 0.95, -400.0), 0.0);
        let (mut s, t0) = (shell(), Instant::now());
        s.touch_down(Src::Bar, 0, 200.0, 5.0, t0, false);
        for i in 1..=5u64 {
            mv(&mut s, t0, 10 * i, 200.0, 5.0 + 20.0 * i as f32); // 2000 dp/с
        }
        s.touch_up(0, ms(t0, 55));
        let tw = s.shade_tw.unwrap();
        assert_eq!(tw.to, 1.0);
        assert!(tw.v0 > 0.0);
    }

    #[test]
    fn stale_touch_with_lost_up_does_not_block_new_gesture() {
        let (mut s, t0) = (shell(), Instant::now());
        s.touch_down(Src::Gest, 0, 200.0, 10.0, t0, false);
        mv(&mut s, t0, 10, 200.0, -30.0);
        // up потерян; через секунду приходит новый палец с другим id
        s.touch_down(Src::Bar, 5, 200.0, 5.0, ms(t0, 1500), false);
        assert_eq!(s.touch.as_ref().map(|t| t.id), Some(5));
        s.touch_cancel();
        // тот же id без up
        s.touch_down(Src::Bar, 5, 200.0, 5.0, ms(t0, 1600), false);
        s.touch_down(Src::Bar, 5, 100.0, 5.0, ms(t0, 1650), false);
        assert_eq!(s.touch.as_ref().map(|t| t.x0), Some(100.0));
    }

    #[test]
    fn live_second_finger_is_ignored_and_does_not_kill_gesture() {
        let (mut s, t0) = (shell(), Instant::now());
        s.touch_down(Src::Bar, 0, 200.0, 5.0, t0, false);
        mv(&mut s, t0, 10, 200.0, 40.0);
        s.touch_down(Src::Home, 1, 50.0, 300.0, ms(t0, 20), false);
        assert_eq!(s.touch.as_ref().map(|t| t.id), Some(0));
        mv(&mut s, t0, 30, 200.0, 120.0);
        assert!(matches!(s.touch.as_ref().unwrap().mode, Mode::ShadeDrag { .. }));
        s.touch_up(1, ms(t0, 35));
        assert!(s.touch.is_some(), "up чужого пальца не снимает жест");
    }

    fn many(n: usize) -> Shell {
        let apps = (0..n).map(|i| one_app(&format!("a{i}"), &format!("a{i}"), &format!("Прил {i:02}"))).collect();
        let mut s = Shell::new(apps, &Config::default());
        s.set_screen((393.0, 816.0));
        s
    }

    /// Задачи рисует композитор: кнопка шлёт Toggle, Домой/Назад — Show(false), блокировка — ничего.
    #[test]
    fn comp_overview_toggle_close_and_lock() {
        use tasks::{CompCmd, COMP_WANTED_FOR_TEST};
        let comp = |a: &[Action]| -> Vec<CompCmd> {
            a.iter().filter_map(|a| if let Action::CompOverview(c) = a { Some(*c) } else { None }).collect()
        };
        COMP_WANTED_FOR_TEST.with(|c| c.set(true));
        let mut s = many(3);
        s.toggle_recents();
        assert_eq!(comp(&s.take_actions()), [CompCmd::Toggle]);
        s.toggle_recents();
        assert_eq!(comp(&s.take_actions()), [CompCmd::Toggle], "повтор — тоже Toggle: закроет композитор");
        s.super_home();
        assert_eq!(comp(&s.take_actions()), [CompCmd::Show(false)]);
        s.close_recents();
        assert_eq!(comp(&s.take_actions()), [CompCmd::Show(false)]);
        s.open_recents();
        assert_eq!(comp(&s.take_actions()), [CompCmd::Show(true)]);
        assert_eq!(s.recents, 0.0, "свой слой не открывается");
        s.locked = true;
        s.toggle_recents();
        assert!(comp(&s.take_actions()).is_empty());
        COMP_WANTED_FOR_TEST.with(|c| c.set(false));

        // Без композитора — старый слой, команд ему нет.
        let mut s = many(3);
        s.toggle_recents();
        assert!(comp(&s.take_actions()).is_empty());
        assert!(s.recents_tw.is_some());
    }

    #[test]
    fn swipe_up_on_home_opens_nothing() {
        let (mut s, t0) = (many(10), Instant::now());
        swipe_up(&mut s, t0, 300.0, 10, 10);
        s.touch_up(0, ms(t0, 120));
        s.update(ms(t0, 600));
        assert!(s.menu.is_none() && s.about.is_none() && s.shade < 0.01 && s.page == 0);
        assert!(s.take_actions().is_empty());
        assert_eq!(s.anim_mask(), 0, "после жеста вверх кадры не идут");
    }

    #[test]
    fn swipe_up_from_gesture_bar_on_home_does_nothing() {
        let (mut s, t0) = (many(10), Instant::now());
        s.touch_down(Src::Gest, 0, 200.0, 10.0, t0, false);
        for i in 1..=8u64 {
            s.touch_move(0, 200.0, 10.0 - 60.0 * i as f32, ms(t0, 10 * i));
        }
        s.touch_up(0, ms(t0, 90));
        s.update(ms(t0, 600));
        assert!(s.menu.is_none() && s.shade < 0.01 && !s.want_text());
        assert_eq!(s.anim_mask(), 0);
    }

    #[test]
    fn idle_home_has_no_animation_and_no_deadline() {
        let s = many(30);
        assert_eq!(s.anim_mask(), 0);
        assert!(s.next_deadline().is_none());
    }

    fn ids_in_order(s: &Shell) -> Vec<String> {
        s.order.iter().map(|&i| s.apps[i].id.clone()).collect()
    }

    #[test]
    fn set_apps_adds_new_at_end_and_keeps_user_order() {
        let mut s = many(6);
        s.order.swap(0, 4); // пользователь переставил
        let before = ids_in_order(&s);
        let mut apps = s.apps.clone();
        let mut extra = apps[0].clone();
        extra.id = "org.gnome.Ptyxis".into();
        extra.name = "Ptyxis".into();
        extra.exec = "ptyxis".into();
        apps.push(extra);
        assert!(s.set_apps(apps));
        let after = ids_in_order(&s);
        assert_eq!(&after[..6], &before[..], "позиции прежних не сдвинулись");
        assert_eq!(after[6], "org.gnome.Ptyxis");
        assert_eq!(s.pages.iter().map(|p| p.len()).sum::<usize>(), 7);
        assert!(!s.set_apps(s.apps.clone()), "без изменений - без работы");
    }

    #[test]
    fn set_apps_removed_disappears_and_indices_follow() {
        let mut s = many(6);
        let gone = s.apps[2].id.clone();
        let keep = s.apps[4].id.clone();
        s.menu = Some(home_menu::menu_for(4, 100.0, 300.0, s.screen));
        s.about = Some(2);
        let mut apps = s.apps.clone();
        apps.remove(2);
        assert!(s.set_apps(apps));
        assert!(!ids_in_order(&s).contains(&gone));
        assert_eq!(s.order.len(), 5);
        assert_eq!(s.apps[s.menu.as_ref().unwrap().app].id, keep, "меню переехало по id");
        assert!(s.about.is_none(), "карточка удалённого закрыта");
    }

    #[test]
    fn set_apps_respects_hidden() {
        let mut s = many(4);
        let h = s.apps[1].id.clone();
        s.hidden.push(h.clone());
        s.order.retain(|&i| i != 1);
        let apps = s.apps.clone();
        let mut apps2 = apps.clone();
        apps2[3].name = "Другое имя".into();
        assert!(s.set_apps(apps2));
        assert!(!ids_in_order(&s).contains(&h), "скрытое не возвращается");
    }

    #[test]
    fn all_apps_land_on_pages_in_order() {
        let s = many(40);
        assert!(s.pages.len() >= 2);
        let flat: Vec<usize> = s.pages.iter().flatten().copied().collect();
        assert_eq!(flat.len(), 40);
        let mut sorted = flat.clone();
        sorted.sort();
        assert_eq!(sorted, (0..40).collect::<Vec<_>>());
    }

    #[test]
    fn super_key_goes_home_and_closes_shade() {
        let mut s = many(40);
        s.go_page(1);
        s.shade = 1.0;
        s.super_home();
        assert_eq!(s.page, 0);
        assert!(s.shade_tw.is_some() || s.shade < 1.0);
    }

    #[test]
    fn long_press_without_move_opens_menu_on_release() {
        let mut s = many(8);
        s.hits_home.push(Hit { x: 0.0, y: 300.0, w: 90.0, h: 110.0, act: Act::App(3) });
        let t0 = Instant::now();
        s.touch_down(Src::Home, 0, 40.0, 340.0, t0, false);
        s.update(ms(t0, 500));
        assert!(s.drag.is_some() && s.menu.is_none());
        s.touch_up(0, ms(t0, 600));
        assert_eq!(s.menu.as_ref().map(|m| m.app), Some(3));
        assert!(s.take_actions().iter().all(|a| !matches!(a, Action::Launch(_))));
    }

    #[test]
    fn menu_hide_removes_app_from_pages_without_holes() {
        let mut s = many(8);
        s.menu = Some(home_menu::menu_for(3, 100.0, 300.0, s.screen));
        s.hide_menu_app();
        assert!(s.menu.is_none());
        assert!(!s.order.contains(&3));
        let flat: Vec<usize> = s.pages.iter().flatten().copied().collect();
        assert_eq!(flat, vec![0, 1, 2, 4, 5, 6, 7]);
    }

    #[test]
    fn back_closes_menu_then_nothing() {
        let mut s = many(8);
        assert!(!s.apply_back());
        s.menu = Some(home_menu::menu_for(1, 100.0, 300.0, s.screen));
        assert!(s.apply_back());
        assert!(s.menu.is_none());
        assert!(!s.apply_back());
    }

    #[test]
    fn dbus_drawer_shims_only_go_home() {
        let mut s = many(40);
        s.go_page(1);
        s.super_home();
        assert!(!s.want_text());
        assert_eq!(s.page, 0);
    }

    #[test]
    fn edge_hold_flips_page_while_dragging() {
        let mut s = many(40);
        s.hits_home.push(Hit { x: 0.0, y: 300.0, w: 90.0, h: 110.0, act: Act::App(0) });
        let t0 = Instant::now();
        s.touch_down(Src::Home, 0, 40.0, 340.0, t0, false);
        s.update(ms(t0, 500));
        s.touch_move(0, 392.0, 340.0, ms(t0, 600));
        s.update(ms(t0, 700));
        assert_eq!(s.page, 0);
        s.update(ms(t0, 1200));
        assert_eq!(s.page, 1, "удержание у края листает страницу");
    }
}
