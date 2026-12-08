// n9-shell: оболочка (стол, ящик приложений, статус-бар, шторка, полоска жестов, недавние, OSD)
// на wlr-layer-shell. Слои создаются один раз: скрытые уезжают за экран margin-ом, EGL не роняется.
// Ящик приложений — не отдельная поверхность, он рисуется внутри Home.
mod anim;
mod apps;
mod dbus;
#[allow(dead_code)]
mod files;
mod draw;
mod icons;
mod osd;
mod prelaunch;
mod thumbs;
mod status_model;
mod statusbar;
mod soak;
mod sys;
mod ui;

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_shm,
    delegate_touch,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Через сколько спрятанная шторка отпускает свои буферы.
const IDLE_RELEASE: Duration = Duration::from_secs(20);
use n9_gfx::present::{gpu_explicit, gpu_wanted, GpuOff, GpuWin};
use n9_gfx::{Canvas, Gfx};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};
use ui::*;
use wayland_client::{
    event_created_child,
    globals::registry_queue_init,
    protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::wp::{
    text_input::zv3::client::{zwp_text_input_manager_v3 as tim, zwp_text_input_v3 as ti},
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as fsm, wp_fractional_scale_v1 as fs},
    viewporter::client::{wp_viewport, wp_viewporter},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self as fth, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self as ftm, ZwlrForeignToplevelManagerV1},
};
use wayland_protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
    zwlr_output_power_v1::{self, ZwlrOutputPowerV1},
};

/// Префикс для поиска системных файлов (отладка на ПК: N9_ROOT=~/n9-build/armroot).
pub fn root() -> &'static str {
    static R: OnceLock<String> = OnceLock::new();
    R.get_or_init(|| std::env::var("N9_ROOT").unwrap_or_default())
}

/// Рисует содержимое поверхности `kind`.
fn paint(kind: Kind, shell: &mut Shell, cv: &mut draw::Cv) {
    if kind != Kind::Home {
        cv.clear();
    }
    match kind {
        Kind::Home => shell.draw_home(cv),
        Kind::Bar => shell.draw_bar(cv),
        Kind::Gest => shell.draw_gest(cv),
        Kind::Shade => shell.draw_shade(cv),
        Kind::Recents => shell.draw_recents(cv),
        Kind::Osd => shell.draw_osd(cv),
        Kind::Popup => shell.draw_popup(cv),
    }
}

/// Обои: cover, один раз в размер экрана, слегка затемнены.
fn make_wall(pw: u32, ph: u32) -> Option<Pixmap> {
    let chosen = || {
        // выбор из Настроек → Обои: одна строка-путь
        let home = std::env::var("HOME").ok()?;
        let t = std::fs::read_to_string(format!("{home}/.config/n9/wallpaper")).ok()?;
        let l = t.lines().next()?.trim().to_string();
        (!l.is_empty() && std::path::Path::new(&l).is_file()).then_some(l)
    };
    let path = std::env::var("N9_WALL").ok().or_else(chosen)
        .unwrap_or_else(|| format!("{}/usr/share/wallpapers/Next/contents/images_dark/1440x2960.png", root()));
    let src = Pixmap::decode_png(&std::fs::read(path).ok()?).ok()?;
    let mut out = Pixmap::new(pw, ph)?;
    let k = (pw as f32 / src.width() as f32).max(ph as f32 / src.height() as f32);
    let (ox, oy) = ((pw as f32 - src.width() as f32 * k) / 2.0, (ph as f32 - src.height() as f32 * k) / 2.0);
    let pp = PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() };
    out.draw_pixmap(0, 0, src.as_ref(), &pp, Transform::from_translate(ox, oy).pre_scale(k, k), None);
    let mut black = tiny_skia::Paint::default();
    black.set_color_rgba8(0, 0, 0, 56);
    out.fill_rect(tiny_skia::Rect::from_xywh(0.0, 0.0, pw as f32, ph as f32)?, &black, Transform::identity(), None);
    Some(out)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Home,
    Bar,
    Gest,
    Shade,
    Recents,
    Osd,
    Popup,
}
impl Kind {
    fn bit(self) -> u32 {
        match self {
            Kind::Home => D_HOME,
            Kind::Bar => D_BAR,
            Kind::Gest => D_GEST,
            Kind::Shade => D_SHADE,
            Kind::Recents => D_RECENTS,
            Kind::Osd => D_OSD,
            Kind::Popup => D_POPUP,
        }
    }
    fn tag(self) -> &'static str {
        match self {
            Kind::Home => "home",
            Kind::Bar => "bar",
            Kind::Gest => "gest",
            Kind::Shade => "shade",
            Kind::Recents => "recents",
            Kind::Osd => "osd",
            Kind::Popup => "popup",
        }
    }
    fn wl_name(self) -> &'static str {
        match self {
            Kind::Home => "n9-home",
            Kind::Bar => "n9-bar",
            Kind::Gest => "n9-gesture",
            Kind::Shade => "n9-shade",
            Kind::Recents => "n9-recents",
            Kind::Osd => "n9-osd",
            Kind::Popup => "n9-popup",
        }
    }
    fn src(self) -> Option<Src> {
        Some(match self {
            Kind::Home => Src::Home,
            Kind::Bar => Src::Bar,
            Kind::Gest => Src::Gest,
            Kind::Shade => Src::Shade,
            Kind::Recents => Src::Recents,
            Kind::Popup => Src::Popup,
            Kind::Osd => return None,
        })
    }
}

struct Surf {
    kind: Kind,
    layer: LayerSurface,
    vp: Option<wp_viewport::WpViewport>,
    fsc: Option<fs::WpFractionalScaleV1>,
    /// GPU-презентер этой поверхности (общий EGL-контекст процесса); None -- рисуем в wl_shm.
    gpu: Option<GpuWin>,
    /// shm-пул создаётся лениво, только для CPU-пути.
    pool: Option<SlotPool>,
    w: u32,
    h: u32,
    configured: bool,
    waiting: Option<Instant>,
    /// Слой уведён за экран; wl_surface и EGL живы.
    parked: bool,
    /// С какого момента слой за экраном (для отпускания буферов шторки).
    parked_at: Option<Instant>,
    /// Успешный кадр уже был — прятать margin-ом можно только после этого.
    buffered: bool,
    /// Геометрия уже ушла композитору.
    armed: bool,
    /// Логический размер, под который посчитан park-margin.
    park_wh: (i32, i32),
}
impl Drop for Surf {
    fn drop(&mut self) {
        // EGL-поверхность -- до уничтожения wl_surface
        self.gpu = None;
        if let Some(v) = self.vp.take() {
            v.destroy();
        }
        if let Some(f) = self.fsc.take() {
            f.destroy();
        }
    }
}

struct TopEnt {
    h: ZwlrForeignToplevelHandleV1,
    info: Top,
}

/// Сколько ждать, пока смахнутое окно закроется само. Qt закрывается до секунды, браузер дольше.
const CLOSE_GRACE: Duration = Duration::from_millis(5000);

struct Wm {
    /// Когда кнопка «Закрыть» последний раз закрыла окно (защита от двойного тапа).
    last_close: Option<Instant>,
    /// Смахнутые в задачах окна: id и когда попросили закрыться. Окно, отказавшееся
    /// закрыться (терминал с работающей программой, «Сохранить?»), возвращается в задачи:
    /// иначе оно живёт невидимым, и его уже не найти и не закрыть.
    closing: Vec<(u64, Instant)>,
    registry: RegistryState,
    seat_state: SeatState,
    output: OutputState,
    shm: Shm,
    compositor: CompositorState,
    layer_shell: LayerShell,
    viewporter: Option<wp_viewporter::WpViewporter>,
    fsmgr: Option<fsm::WpFractionalScaleManagerV1>,
    /// DPMS. Нет глобала — None, `screen_on` остаётся true.
    power_mgr: Option<ZwlrOutputPowerManagerV1>,
    powers: Vec<ZwlrOutputPowerV1>,
    /// Выходы, для которых уже зван get_output_power (старт и new_output — один объект).
    power_outs: Vec<wl_output::WlOutput>,
    surfs: Vec<Surf>,
    /// Общие шрифты/атласы процесса и базовый GPU-презентер (от него `sibling()` для каждой поверхности).
    gfx: Gfx,
    gpu0: Option<GpuWin>,
    scale: f64,
    int_scale: i32,
    abgr: bool,
    shell: Shell,
    home_layer: Layer,
    seat: Option<wl_seat::WlSeat>,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    ptr_down: bool,
    touch_src: Option<Kind>,
    tops_mgr: Option<ZwlrForeignToplevelManagerV1>,
    tops: Vec<TopEnt>,
    new_tops: Vec<TopEnt>,
    bus: Option<dbus::Bus>,
    /// Очередь команд задачам композитора (один поток, порядок сохраняется).
    /// Не ответил — откат на свой слой (см. tasks::comp_worker).
    comp_tx: std::sync::mpsc::Sender<ui::tasks::CompCmd>,
    /// Снимки окон для экрана задач (только пока он открыт).
    cap: thumbs::Capture,
    /// Счётчик для Top.id и Top.seq.
    top_ctr: u64,
    fast: Arc<AtomicBool>,
    /// Будит поток статуса при смене шторки и экрана (он спит без тайм-аута).
    status_nudge: sys::StatusNudge,
    qh: QueueHandle<Wm>,
    conn_ok: bool,
    ti_mgr: Option<tim::ZwpTextInputManagerV3>,
    ti: Option<ti::ZwpTextInputV3>,
    ti_entered: bool,
    ti_pending: TiPending,
    ti_applied: Option<(bool, String)>,
    kb_demand: bool,
    /// Палец на экране: прогрев иконок в этот pump не трогаем.
    finger: bool,
    /// Имена для прогрева (материал + иконки приложений). Курсор не сбрасывается каждый pump.
    warm_names: Vec<String>,
    warm_cursor: usize,
    warm_px: u32,
    /// Подряд идущие pump, где прогрев ничего не сдвинул. После порога не будим цикл каждые 16 мс.
    warm_stall: u8,
    /// `warmup_ui` уже зван для текущего px. Пустой список — не повод звать снова.
    warm_ui_done: bool,
    /// Число `shell.apps` на момент сборки `warm_names`.
    warm_apps: (usize, u32),
    /// DPMS on. Пока событий нет — true (headless тоже).
    screen_on: bool,
    /// Когда последний раз звали set_status.
    status_at: Instant,
    /// false до первого set_status и сразу после Off→On.
    status_seen: bool,
}

#[derive(Default)]
struct TiPending {
    commit: Option<String>,
    preedit: Option<String>,
    del: Option<(u32, u32)>,
}

impl Wm {
    fn eff_scale(&self) -> f64 {
        if self.fsmgr.is_some() && self.viewporter.is_some() {
            self.scale
        } else {
            self.int_scale as f64
        }
    }

    fn has(&self, k: Kind) -> bool {
        self.surfs.iter().any(|s| s.kind == k)
    }

    fn layer_for(&self, kind: Kind) -> Layer {
        match kind {
            Kind::Home => self.home_layer,
            Kind::Bar => Layer::Top,
            _ => Layer::Overlay,
        }
    }

    /// Логический размер экрана: configure стола, иначе режим выхода / масштаб.
    fn known_screen(&self) -> Option<(i32, i32)> {
        if let Some(h) = self.surfs.iter().find(|s| s.kind == Kind::Home) {
            if h.configured && h.w > 0 && h.h > 0 {
                return Some((h.w as i32, h.h as i32));
            }
        }
        let (ow, oh) = output_px(&self.output)?;
        if ow <= 0 || oh <= 0 {
            return None;
        }
        let s = self.eff_scale();
        if s < 0.1 {
            return None;
        }
        Some(((ow as f64 / s).round() as i32, (oh as f64 / s).round() as i32))
    }

    fn park_wh(&self) -> (i32, i32) {
        if let Some((w, h)) = self.known_screen() {
            return (w.max(1), h.max(1));
        }
        let w = self.shell.screen.0.round() as i32;
        let h = self.shell.screen.1.round() as i32;
        (w.max(1), h.max(1))
    }

    /// Видимая геометрия — как прежний `create`.
    fn create(&mut self, kind: Kind) {
        self.spawn(kind, true);
    }

    /// Первый commit. `shown == false` — сразу за экраном, без кадра на глазах у пользователя.
    fn spawn(&mut self, kind: Kind, shown: bool) {
        if self.has(kind) {
            return;
        }
        let qh = self.qh.clone();
        let surface = self.compositor.create_surface(&qh);
        let vp = match (&self.viewporter, &self.fsmgr) {
            (Some(v), Some(_)) => Some(v.get_viewport(&surface, &qh, ())),
            _ => None,
        };
        let fsc = self.fsmgr.as_ref().map(|m| m.get_fractional_scale(&surface, &qh, ()));
        let layer = self.layer_for(kind);
        let ls = self.layer_shell.create_layer_surface(&qh, surface, layer, Some(kind.wl_name()), None);
        ls.set_keyboard_interactivity(KeyboardInteractivity::None);
        let gpu = self.gpu0.as_ref().map(|g| g.sibling());
        let pool = if gpu.is_none() { SlotPool::new(4096, &self.shm).ok() } else { None };
        let size = shown_place(kind).size;
        self.surfs.push(Surf {
            kind,
            layer: ls,
            vp,
            fsc,
            gpu,
            pool,
            w: size.0,
            h: size.1,
            configured: false,
            waiting: None,
            parked: false,
            parked_at: None,
            buffered: false,
            armed: false,
            park_wh: (0, 0),
        });
        let idx = self.surfs.len() - 1;
        self.apply_geom(idx, !shown);
        self.shell.dirty |= kind.bit();
    }

    fn apply_geom(&mut self, idx: usize, parked: bool) {
        let (w, h) = {
            let (pw, ph) = self.park_wh();
            (pw.max(1), ph.max(1))
        };
        if let Some(s) = self.surfs.get(idx) {
            if s.armed && s.parked == parked && (!parked || s.park_wh == (w, h)) {
                return;
            }
        }
        let kind = self.surfs[idx].kind;
        let place = if parked { hidden_place(kind, w, h) } else { shown_place(kind) };
        let Wm { surfs, compositor, shell, .. } = self;
        let sf = &mut surfs[idx];
        sf.layer.set_anchor(place.anchor);
        sf.layer.set_size(place.size.0, place.size.1);
        sf.layer.set_exclusive_zone(place.excl);
        sf.layer.set_margin(place.margin.0, place.margin.1, place.margin.2, place.margin.3);
        let wl = sf.layer.wl_surface().clone();
        if place.pass {
            // пустой регион: касания проходят сквозь слой
            if let Ok(r) = Region::new(compositor) {
                wl.set_input_region(Some(r.wl_region()));
            }
        } else {
            wl.set_input_region(None);
        }
        sf.layer.commit();
        if place.size.0 > 0 {
            sf.w = place.size.0;
        }
        if place.size.1 > 0 {
            sf.h = place.size.1;
        }
        if parked != sf.parked || sf.parked_at.is_none() {
            sf.parked_at = parked.then(Instant::now);
        }
        sf.parked = parked;
        sf.armed = true;
        sf.park_wh = (w, h);
        if !parked {
            shell.dirty |= kind.bit();
        }
    }

    /// Скрыть, не уничтожая EGL. Пока панель видима, margin не трогаем — это делает вызывающий при `need_* == false`.
    fn hide(&mut self, kind: Kind) {
        let Some(idx) = self.surfs.iter().position(|s| s.kind == kind) else { return };
        let (parked, buffered, armed) = {
            let s = &self.surfs[idx];
            (s.parked, s.buffered, s.armed)
        };
        // Рождён за экраном, кадра ещё не было — margin уже стоит, не дёргаем до буфера.
        if parked && !buffered {
            return;
        }
        if !buffered && !armed {
            return;
        }
        // Буфер есть — увести margin-ом. Либо show успел до первого кадра: иначе пустой слой ловит касания.
        self.apply_geom(idx, true);
    }

    fn sync_panel(&mut self, kind: Kind, need: bool) {
        let idx = self.surfs.iter().position(|s| s.kind == kind);
        let Some(idx) = idx else {
            // Задачи рисует композитор: запасной слой n9-recents заранее не держим (полноэкранные
            // буферы впустую). Понадобится, только если композитор не ответил — тогда need станет true.
            if kind == Kind::Recents && !need && ui::tasks::comp_overview_wanted() {
                return;
            }
            // скрытые — только когда известен размер, чтобы margin увёл слой целиком
            if need || self.known_screen().is_some() {
                self.spawn(kind, need);
            }
            return;
        };
        if need {
            self.apply_geom(idx, false);
        } else {
            self.hide(kind);
        }
    }

    fn warm_pending(&self) -> bool {
        warm_is_pending(self.warm_stall, self.warm_names.is_empty(), self.warm_cursor, self.warm_names.len())
    }

    /// DPMS: один zwlr_output_power на уже известный wl_output, без второго bind выхода.
    fn bind_output_power(&mut self, output: &wl_output::WlOutput, qh: &QueueHandle<Self>) {
        let Some(pm) = self.power_mgr.clone() else { return };
        if self.power_outs.iter().any(|o| o == output) {
            return;
        }
        self.power_outs.push(output.clone());
        self.powers.push(pm.get_output_power(output, qh, ()));
    }

    /// Порция иконок в простое. `warmup_ui` — один раз на масштаб, не каждый pump.
    /// Пустой список не прогрев и не stall: будить нечего.
    fn warmup_icons(&mut self) {
        if !self.screen_on || self.shell.anim_mask() != 0 || self.finger {
            return;
        }
        // draw_app рисует значок как 56*0.86 dp; ключ атласа — этот размер в физических px, и путь файла, не имя.
        let scale = self.eff_scale();
        let px = (56.0 * 0.86 * scale).round() as u32;
        let n_apps = self.shell.apps.len();
        if !self.warm_ui_done || self.warm_px != px {
            self.gfx.warmup_ui(scale as f32);
            self.warm_ui_done = true;
        }
        // Пересбор по px или числу приложений, не потому что список пуст.
        if self.warm_px != px || self.warm_apps != (n_apps, self.shell.apps_gen) {
            self.warm_names = icon_warm_list(&self.shell.apps, &mut self.shell.r.icons);
            self.warm_px = px;
            self.warm_apps = (n_apps, self.shell.apps_gen);
            self.warm_cursor = 0;
            self.warm_stall = 0;
            if self.warm_names.is_empty() {
                // Нечего греть: иначе warm_pending вечно true и цикл тикает 16 мс в простое.
                self.warm_stall = u8::MAX;
                return;
            }
        }
        if self.warm_names.is_empty() || self.warm_cursor >= self.warm_names.len() {
            return;
        }
        let tail = self.warm_names.len() - self.warm_cursor;
        let left = self.gfx.warmup_shell_chunk(&self.warm_names[self.warm_cursor..], px, 8).min(tail);
        let step = tail - left;
        if step == 0 {
            self.warm_stall = self.warm_stall.saturating_add(1);
            return;
        }
        self.warm_stall = 0;
        self.warm_cursor += step;
    }

    fn draw(&mut self, idx: usize) {
        if !self.surfs[idx].configured || self.surfs[idx].w == 0 || self.surfs[idx].h == 0 {
            let bit = self.surfs[idx].kind.bit();
            self.shell.dirty |= bit;
            return;
        }
        let scale = self.eff_scale();
        let abgr = self.abgr;
        let qh = self.qh.clone();
        let out = output_px(&self.output);
        let Wm { surfs, shell, gfx, shm, .. } = self;
        let sf = &mut surfs[idx];
        let (lw, lh) = (sf.w.max(1), sf.h.max(1));
        let (pw, ph) = buffer_px(lw as f64, lh as f64, scale, out);
        // CPU-копия обоев освобождается после загрузки в видеопамять (GPU); при откате на shm читаем файл заново.
        let gpu_holds = sf.gpu.is_some() && shell.wall_gpu == Some((pw, ph));
        if sf.kind == Kind::Home && !gpu_holds && shell.wall.as_ref().map(|w| (w.width(), w.height())) != Some((pw, ph)) {
            shell.wall = make_wall(pw, ph);
            shell.wall_gpu = None;
        }
        let sc = (pw as f64 / lw as f64) as f32;
        let kind = sf.kind;
        let surf = sf.layer.wl_surface().clone();
        // GPU-путь. textures-not-ready — не кадр и не отказ от GPU; прочее — откат на wl_shm.
        if let Some(g) = sf.gpu.as_mut() {
            let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
            let (vp, int_scale, qh2, s2) = (sf.vp.clone(), scale as i32, qh.clone(), surf.clone());
            let r = g.render(
                sp,
                pw,
                ph,
                sc,
                gfx,
                |c| {
                    let mut cv = draw::Cv::new(c);
                    paint(kind, shell, &mut cv);
                },
                || {
                    if let Some(vp) = &vp {
                        s2.set_buffer_scale(1);
                        vp.set_destination(lw as i32, lh as i32);
                    } else {
                        s2.set_buffer_scale(int_scale);
                    }
                    s2.frame(&qh2, s2.clone());
                },
            );
            match r {
                Ok(()) => {
                    // Пустой damage: Ok без swap и без frame callback. Не ставим waiting — иначе pump ждёт колбэк, которого нет.
                    let shown = g.presented();
                    sf.buffered = true;
                    if shown {
                        sf.waiting = Some(Instant::now());
                    }
                    if kind == Kind::Home && shell.wall_lost {
                        // видеопамять обоев потеряна: перечитать файл, следующий кадр загрузит заново
                        shell.wall_lost = false;
                        shell.wall_gpu = None;
                        shell.wall = make_wall(pw, ph);
                        shell.dirty |= ui::D_HOME;
                    }
                    return;
                }
                Err(e) if e.contains("textures-not-ready") => {
                    // пустой кадр без текстур не показываем; GPU и EGL оставляем, pump повторит
                    shell.dirty |= kind.bit();
                    return;
                }
                Err(e) => {
                    eprintln!("n9-shell: GPU-кадр не удался ({e}); поверхность {:?} переходит на wl_shm", kind);
                    if let Some(g) = sf.gpu.as_mut() {
                        g.drop_surface();
                    }
                    sf.gpu = None;
                    if kind == Kind::Home && shell.wall.is_none() {
                        shell.wall = make_wall(pw, ph);
                        shell.wall_gpu = None;
                    }
                }
            }
        }
        if sf.pool.is_none() {
            sf.pool = SlotPool::new(4096, &*shm).ok();
        }
        let Some(pool) = sf.pool.as_mut() else {
            shell.dirty |= kind.bit();
            return;
        };
        let stride = pw as i32 * 4;
        let fmt = if abgr { wl_shm::Format::Abgr8888 } else { wl_shm::Format::Argb8888 };
        let Ok((buffer, canvas)) = pool.create_buffer(pw as i32, ph as i32, stride, fmt) else {
            shell.dirty |= kind.bit();
            return;
        };
        {
            let mut c = Canvas::new(canvas, pw, ph, sc, gfx);
            let mut cv = draw::Cv::new(&mut c);
            paint(kind, shell, &mut cv);
        }
        if !abgr {
            for p in canvas.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
        }
        if let Some(vp) = &sf.vp {
            surf.set_buffer_scale(1);
            vp.set_destination(lw as i32, lh as i32);
        } else {
            surf.set_buffer_scale(scale as i32);
        }
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        surf.frame(&qh, surf.clone());
        let _ = buffer.attach_to(&surf);
        sf.layer.commit();
        sf.waiting = Some(Instant::now());
        sf.buffered = true;
    }

    /// Шторка, спрятанная за экран дольше IDLE_RELEASE, отпускает EGL-поверхность: её цепочка
    /// полноэкранных буферов (3–4 × 10 МБ) освобождается. Следующий кадр создаст поверхность заново.
    fn release_idle_buffers(&mut self, now: Instant) {
        for sf in self.surfs.iter_mut() {
            if sf.kind != Kind::Shade || !sf.parked || !sf.buffered || sf.waiting.is_some() {
                continue;
            }
            if sf.parked_at.is_some_and(|t| now.saturating_duration_since(t) >= IDLE_RELEASE) {
                if let Some(g) = sf.gpu.as_mut() {
                    g.drop_surface();
                    sf.buffered = false;
                    eprintln!("n9-shell: шторка спрятана {} с — буферы отпущены", IDLE_RELEASE.as_secs());
                }
            }
        }
    }

    /// Показать/спрятать панели и перерисовать грязные. Слои не уничтожаются.
    fn pump(&mut self) {
        let now = Instant::now();
        for (id, pm) in self.cap.take_done() {
            self.shell.set_thumb(id, pm);
        }
        self.shell.update(now);
        // шторка/недавние/OSD/popup: один раз создаём (скрытыми, когда известен размер) и больше не роняем
        self.sync_panel(Kind::Shade, self.shell.need_shade());
        self.sync_panel(Kind::Recents, self.shell.need_recents());
        self.sync_panel(Kind::Osd, self.shell.need_osd());
        self.sync_panel(Kind::Popup, self.shell.need_popup());
        self.release_idle_buffers(now);
        for i in 0..self.surfs.len() {
            let (kind, ok) = {
                let s = &self.surfs[i];
                let waiting_ms = s.waiting.map(|t| t.elapsed().as_millis() as u64);
                let dirty = self.shell.dirty & s.kind.bit() != 0;
                let sized = s.w > 0 && s.h > 0;
                // parked: не рисуем и не снимаем dirty — кадр нужен, когда слой покажут.
                let paint = !s.parked && sized && should_paint(s.configured, waiting_ms, dirty, self.screen_on);
                (s.kind, paint)
            };
            let bit = kind.bit();
            if ok {
                self.shell.dirty &= !bit;
                self.draw(i);
                if self.shell.anim_mask() & bit != 0 {
                    self.shell.dirty |= bit;
                }
            }
        }
        self.run_actions();
        self.sync_text();
        if self.screen_on {
            self.warmup_icons();
        }
    }

    /// Фокус клавиатуры на столе и состояние text-input-v3, пока открыт ящик (поиск).
    fn sync_text(&mut self) {
        let want = self.shell.want_text();
        if want != self.kb_demand {
            self.kb_demand = want;
            let mode = if want { KeyboardInteractivity::OnDemand } else { KeyboardInteractivity::None };
            if let Some(s) = self.surfs.iter().find(|s| s.kind == Kind::Home) {
                s.layer.set_keyboard_interactivity(mode);
                s.layer.commit();
            }
        }
        let Some(t) = &self.ti else { return };
        if !self.ti_entered {
            return;
        }
        let state = (want, self.shell.text_surround());
        if self.ti_applied.as_ref() == Some(&state) {
            return;
        }
        if want {
            t.enable();
            t.set_surrounding_text(state.1.clone(), state.1.len() as i32, state.1.len() as i32);
            t.set_content_type(ti::ContentHint::None, ti::ContentPurpose::Normal);
        } else {
            t.disable();
        }
        t.commit();
        self.ti_applied = Some(state);
    }

    fn run_actions(&mut self) {
        for a in self.shell.take_actions() {
            match a {
                Action::Launch(x) => sys::launch_as(&x, self.shell.launch_app_id.as_deref()),
                Action::Back => {
                    if !self.shell.apply_back() {
                        ui::perform_back();
                    }
                }
                Action::Settings => {
                    let has = std::env::var("PATH").unwrap_or_default().split(':').any(|d| std::path::Path::new(d).join("n9-settings").is_file());
                    if has {
                        sys::launch("n9-settings");
                    } else if let Some(app) = self.shell.apps.iter().find(|a| a.id == "org.kde.mobile.plasmasettings") {
                        sys::launch_as(&app.exec.clone(), Some(&app.id.clone()));
                    }
                }
                Action::Lock => sys::spawn("loginctl", &["lock-session"]),
                Action::PowerOff => match &self.bus {
                    Some(b) => b.power("PowerOff", "poweroff"),
                    None => sys::spawn("systemctl", &["poweroff"]),
                },
                Action::Reboot => match &self.bus {
                    Some(b) => b.power("Reboot", "reboot"),
                    None => sys::spawn("systemctl", &["reboot"]),
                },
                Action::SetWifi(b) => sys::set_wifi(b),
                Action::SetWwan(b) => sys::set_wwan(b),
                Action::SetBt(b) => sys::set_bt(b),
                Action::SetAirplane(on, w, m, b) => sys::set_airplane(on, w, m, b),
                Action::SetHotspot(b) => sys::set_hotspot(b),
                Action::SetDnd(b) => sys::set_dnd(b),
                Action::SetCaffeine(b) => sys::set_caffeine(b),
                Action::Detail(pg) => sys::launch(&format!("n9-settings --page {pg}")),
                Action::SetTorch(b) => sys::set_torch(b),
                Action::ToggleMute => sys::toggle_mute(),
                Action::SetBright(v) => match &self.bus {
                    Some(b) => b.set_brightness(v),
                    None => sys::set_bright(v),
                },
                Action::SetVolume(v) => sys::set_volume(v),
                Action::ShowDesktop(b) => sys::show_desktop(b),
                Action::MinimizeAll => {
                    for t in self.tops.iter().filter(|t| ui::minimize_all_takes(&t.info)) {
                        t.h.set_minimized();
                    }
                    self.sync_tops();
                }
                Action::ActivateTop(i) => {
                    if let Some(t) = self.tops.get(i) {
                        prelaunch::on_activate(&t.info.app_id);
                        t.h.unset_minimized();
                        if let Some(seat) = &self.seat {
                            t.h.activate(seat);
                        }
                    }
                }
                Action::CloseTop(id) => {
                    if let Some(t) = self.tops.iter_mut().find(|t| t.info.id == id) {
                        t.info.hidden = true;
                        t.h.close();
                        self.closing.retain(|(c, _)| *c != id);
                        self.closing.push((id, Instant::now()));
                    }
                }
                Action::CloseActive => {
                    // Двойной тап, пока окно ещё закрывается (Qt — до секунды), не закрывает второе.
                    let now = Instant::now();
                    if self.last_close.is_some_and(|t| now.duration_since(t) < Duration::from_millis(1200)) {
                        continue;
                    }
                    // Активное окно; если активного нет (фокус у оболочки) — самое свежее.
                    // Звонок и будильник не закрываем; hidden не ставим: окно, спросившее
                    // «Сохранить?», должно остаться в задачах.
                    let pick = self
                        .tops
                        .iter()
                        .position(|t| t.info.activated && ui::close_takes(&t.info))
                        .or_else(|| {
                            self.tops
                                .iter()
                                .enumerate()
                                .filter(|(_, t)| ui::close_takes(&t.info))
                                .max_by_key(|(_, t)| t.info.seq)
                                .map(|(i, _)| i)
                        });
                    if let Some(t) = pick.and_then(|i| self.tops.get(i)) {
                        t.h.close();
                        self.last_close = Some(now);
                    }
                    self.shell.dirty |= ui::D_GEST;
                }
                Action::CaptureThumbs(true) => {
                    let ids = thumbs::capture_order(&self.shell.tops);
                    let want: Vec<(u64, String, String)> = ids
                        .iter()
                        .filter_map(|id| self.shell.tops.iter().find(|t| t.id == *id))
                        .map(|t| (t.id, t.app_id.clone(), t.title.clone()))
                        .collect();
                    let target = ui::tasks::well_px(self.scale as f32, self.shell.screen.1);
                    self.cap.begin(&self.qh, &want, target);
                }
                Action::CaptureThumbs(false) => self.cap.cancel(),
                Action::CompOverview(cmd) => {
                    // Задачи рисует композитор (org.n9.Comp1). Нет ответа — старый слой n9-recents;
                    // закрывать на нём нечего, достаточно отметки.
                    let _ = self.comp_tx.send(cmd);
                }
                Action::NotifDismiss(id) => {
                    if let Some(b) = &self.bus {
                        b.dismiss(id)
                    }
                }
                Action::NotifDismissAll => {
                    if let Some(b) = &self.bus {
                        b.dismiss_all()
                    }
                }
                Action::NotifRefresh => {
                    if let Some(b) = &self.bus {
                        b.refresh_notifs()
                    }
                }
                Action::NotifInvoke(id, act) => {
                    if let Some(b) = &self.bus {
                        b.invoke(id, act)
                    }
                }
                Action::ShadeOpened(o) => {
                    self.fast.store(o, Ordering::Relaxed);
                    self.status_nudge.shade();
                }
            }
        }
    }

    /// Срок ближайшей проверки смахнутых окон (для таймаута главного цикла).
    fn closing_deadline(&self) -> Option<Instant> {
        self.closing.iter().map(|(_, t)| *t + CLOSE_GRACE).min()
    }

    /// Окно, не закрывшееся за CLOSE_GRACE, снова показать в задачах.
    fn reap_closing(&mut self, now: Instant) {
        if self.closing.is_empty() {
            return;
        }
        let mut back = false;
        let tops = &mut self.tops;
        self.closing.retain(|(id, at)| {
            let Some(t) = tops.iter_mut().find(|t| t.info.id == *id) else {
                return false; // закрылось — забыть
            };
            if now.duration_since(*at) < CLOSE_GRACE {
                return true;
            }
            eprintln!("n9-shell: окно {} ({}) не закрылось — снова в задачах", id, t.info.app_id);
            // Предзапущенное (префикс) остаётся скрытым; обычное окно — снова в задачах.
            t.info.hidden = t.info.app_id.starts_with(prelaunch::PREFIX);
            back = true;
            false
        });
        if back {
            self.sync_tops();
        }
    }

    fn sync_tops(&mut self) {
        self.shell.tops = self.tops.iter().map(|t| t.info.clone()).collect();
        prelaunch::on_tops(&self.shell.tops);
        self.shell.has_tops = self.tops_mgr.is_some();
        self.shell.dirty |= D_RECENTS | ui::D_GEST;
    }

    fn kind_of(&self, s: &wl_surface::WlSurface) -> Option<Kind> {
        self.surfs.iter().find(|x| x.layer.wl_surface() == s).map(|x| x.kind)
    }

    fn t_down(&mut self, s: &wl_surface::WlSurface, id: i32, x: f64, y: f64) {
        let Some(k) = self.kind_of(s) else { return };
        let Some(src) = k.src() else { return };
        let open = if src == Src::Gest { self.shell.closable() } else { false };
        self.touch_src = Some(k);
        self.finger = true;
        self.shell.touch_down(src, id, x as f32, y as f32, Instant::now(), open);
        self.after_input();
    }
    fn t_move(&mut self, id: i32, x: f64, y: f64) {
        self.shell.touch_move(id, x as f32, y as f32, Instant::now());
        self.after_input();
    }
    fn t_up(&mut self, id: i32) {
        self.finger = false;
        self.touch_src = None;
        self.shell.touch_up(id, Instant::now());
        self.after_input();
    }
    fn after_input(&mut self) {
        self.pump();
    }
}

fn desk_view(view: &str) -> bool {
    matches!(
        view,
        "desk-grid" | "desk-empty" | "desk-many" | "desk-long" | "desk-live" | "desk-live-big" | "desk-live-small" | "desk-tree" | "desk-compact" | "ctx-folder" | "ctx-file" | "ctx-empty"
            | "ctx-app" | "ctx-select"
    )
}

fn desk_fixture(view: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("n9desk-dump-{}-{view}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("каталог кадра");
    match view {
        "desk-empty" | "ctx-empty" => {}
        "desk-many" => {
            for i in 1..=50 {
                std::fs::write(dir.join(format!("заметка-{i:02}.txt")), b"x").unwrap();
            }
        }
        "desk-long" => {
            let name = "очень-длинное-имя-документа-рабочего-стола-которое-не-влезает-в-ячейку.txt";
            std::fs::write(dir.join(name), b"long").unwrap();
            std::fs::write(dir.join("заметка.txt"), b"a").unwrap();
            let _ = std::fs::create_dir(dir.join("Документы"));
        }
        _ => {
            for folder in ["Видео", "Документы", "Загрузки", "Музыка", "Изображения"] {
                std::fs::create_dir_all(dir.join(folder)).unwrap();
            }
            std::fs::write(dir.join("Документы.n9color"), "green").unwrap();
            std::fs::write(dir.join("Документы/список.txt"), "один\n").unwrap();
            std::fs::write(dir.join("заметка.txt"), "привет\n").unwrap();
            std::fs::write(dir.join("отчёт.pdf"), b"%PDF-1.1\n").unwrap();
            std::fs::write(dir.join("очень-длинное-имя-документа-рабочего-стола.txt"), b"q").unwrap();
            if let Some(mut pm) = Pixmap::new(64, 48) {
                pm.fill(tiny_skia::Color::from_rgba8(218, 68, 83, 255));
                let _ = pm.save_png(dir.join("снимок.png"));
            }
        }
    }
    dir
}

fn recents_sample() -> Pixmap {
    let mut pm = Pixmap::new(160, 280).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(61, 174, 233, 255));
    if let Some(rect) = tiny_skia::Rect::from_xywh(18.0, 36.0, 124.0, 28.0) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(252, 252, 252, 255);
        pm.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
    }
    pm
}

fn dump(path: &str) {
    // Без Wayland: размер панели из n9_gfx::panel (1080×2244 → 393×816 dp), N9_SIZE=WxH переопределяет.
    let (pw, ph, s, lw_dp, lh_dp) = n9_gfx::panel::dump_geometry();
    let view_early = std::env::var("N9_VIEW").unwrap_or_else(|_| "home".into());
    if desk_view(&view_early) {
        let dir = desk_fixture(&view_early);
        std::env::set_var("N9_DESK_DIR", &dir);
        std::env::set_var("N9_LIVE_ROOT", &dir);
        std::env::set_var("N9_TRASH", dir.join("trash"));
        std::env::set_var("N9_CONFIG_DIR", &dir);
        let mode = if matches!(view_early.as_str(), "desk-live" | "desk-live-big" | "desk-live-small" | "desk-tree" | "desk-compact") { "live" } else { "grid" };
        std::env::set_var("N9_DESKTOP_MODE", mode);
        if view_early == "desk-empty" || view_early == "ctx-empty" {
            std::env::set_var("N9_DESK_APPS", "0");
        }
    } else {
        // Кадры дома не должны подхватить desktop_mode из shell.toml машины сборки.
        std::env::set_var("N9_DESKTOP_MODE", "android");
    }
    ui::tile_text::init_font_scale_from_env();
    let cfg = apps::load_config();
    let apps = apps::load(&cfg);
    let mut sh = Shell::new(apps, &cfg);
    sh.set_screen((lw_dp as f32, lh_dp as f32));
    sh.st = sys::Status {
        wifi: true,
        wifi_ssid: std::env::var("N9_SSID").unwrap_or_else(|_| "Home_5G".into()),
        wwan: true,
        bt: true,
        torch: false,
        bright: 0.62,
        volume: 0.4,
        muted: false,
        battery: 78,
        charging: std::env::var("N9_CHARGING").ok().as_deref() == Some("1"),
        operator: std::env::var("N9_OP").unwrap_or_else(|_| "Оператор".into()),
        signal: 3,
        wifi_sig: 3,
        ..Default::default()
    };
    sh.time = "10:21".into();
    sh.date = sys::date_ru();
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    sh.notifs = vec![
        Notif { id: 1, app: "Сообщения".into(), icon: "org.kde.spacebar".into(), summary: "Анна".into(), body: "Увидимся вечером? Я уже выезжаю".into(), ts_ms: now_ms - 120_000 },
        Notif { id: 2, app: "Часы".into(), icon: "org.kde.kclock".into(), summary: "Будильник".into(), body: "07:30 — Подъём".into(), ts_ms: now_ms - 3_600_000 * 2 },
        Notif { id: 3, app: "Системные обновления".into(), icon: "".into(), summary: "Доступно 5 обновлений".into(), body: "Нажмите, чтобы установить".into(), ts_ms: now_ms - 3_600_000 * 5 },
    ];
    sh.has_notifd = true;
    sh.wall = make_wall(pw, ph);
    let view = std::env::var("N9_VIEW").unwrap_or_else(|_| "home".into());
    let p: f32 = std::env::var("N9_P").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let mk_top = |n: u64, t: &str, id: &str| Top { id: n, seq: n, title: t.into(), app_id: id.into(), ..Default::default() };
    sh.tops = vec![mk_top(1, "Калькулятор", "org.kde.kalk"), mk_top(2, "Настройки", "org.kde.mobile.plasmasettings"), mk_top(3, "Firefox — Новости мира и очень длинный заголовок", "firefox")];
    if view.starts_with("recents") {
        let n = if view == "recents-many" { 7 } else if view == "recents-empty" { 0 } else { 3 };
        let names = ["Konsole", "Часы", "Сообщения", "Файлы"];
        for k in 3..n {
            sh.tops.push(mk_top(k as u64 + 1, names[k % 4], "org.kde.konsole"));
        }
        sh.tops.truncate(n);
        let (tw, th) = ui::tasks::well_px(s, ph as f32 / s);
        // у первой карточки снимка нет (значок), у остальных фейковые
        let with = if view == "recents" { 2 } else { n };
        let ids: Vec<u64> = sh.tops.iter().take(with).skip(1.min(with)).map(|t| t.id).collect();
        for id in ids {
            sh.demo_thumb(id, thumbs::fake(id as u32, tw, th));
        }
        if view == "recents-many" {
            sh.rscroll = 1.4 * (ui::tasks::CARD_W + ui::tasks::GAP);
        }
    }
    match view.as_str() {
        // Два листа, каждый на весь экран: «shade» — плитки, «notifs» — уведомления.
        "shade" => sh.shade = p,
        "notifs" => {
            sh.shade_kind = ui::ShadeKind::Notifs;
            sh.shade = p;
        }
        "power" => {
            sh.shade = 1.0;
            sh.power_t = 1.0;
        }
        "recents" => {
            sh.recents = 1.0;
            if let Some(id) = sh.tops.iter().find(|t| t.app_id == "firefox").map(|t| t.id) {
                let (tw, th) = ui::tasks::well_px(s, ph as f32 / s);
                if let Some(pm) = ui::thumb_cap::fit_cover(&recents_sample(), tw, th) {
                    sh.set_thumb(id, pm);
                }
                // set_thumb ставит born = сейчас: значок ещё поверх кадра. Кадр дампа — уже проявившийся.
                if let Some(pm) = ui::thumb_cap::fit_cover(&recents_sample(), tw, th) {
                    sh.demo_thumb(id, pm);
                }
            }
        }
        "recents-many" | "recents-empty" => sh.recents = 1.0,
        "recents-closing" => {
            sh.recents = 1.0;
            sh.demo_closing(std::env::var("N9_CLOSE_SLOT").ok().and_then(|v| v.parse().ok()).unwrap_or(1), std::env::var("N9_CLOSE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(90));
        }
        "popup" => {
            sh.popup = Some(sh.notifs[0].clone());
            sh.popup_p = 1.0;
        }
        // Вторая страница стола (если приложений хватает на две).
        "home2" => {
            sh.go_page(1);
            sh.settle_page();
        }
        "osd" => sh.osd = Some(("volume".into(), 0.4, Instant::now() - Duration::from_millis(osd::IN_MS as u64))),
        "osd-bright" => sh.osd = Some(("brightness".into(), 0.62, Instant::now() - Duration::from_millis(osd::IN_MS as u64))),
        _ => {}
    }
    if desk_view(&view) {
        sh.desk_pose(&view);
    }
    // Весь экран одним кадром: CPU (по умолчанию) или offscreen GPU (N9_GPU=1, на ПК только Mesa llvmpipe).
    let compose = |c: &mut Canvas, sh: &mut Shell| {
        let mut cv = draw::Cv::new(c);
        sh.draw_home(&mut cv);
        sh.draw_bar(&mut cv);
        cv.oy = ph as f32 / s - GEST_H;
        sh.draw_gest(&mut cv);
        cv.oy = 0.0;
        if view == "shade" || view == "notifs" || view == "power" {
            sh.draw_shade(&mut cv);
        }
        if view.starts_with("recents") {
            sh.draw_recents(&mut cv);
        }
        if view == "popup" {
            // heads-up рисуется в своей поверхности под строкой состояния
            cv.oy = BAR_H;
            cv.set_clip(Some([0.0, BAR_H, pw as f32 / s, POP_H]));
            sh.draw_popup(&mut cv);
            cv.set_clip(None);
            cv.oy = 0.0;
        }
        if view == "osd" || view == "osd-bright" {
            // Живой слой — 240×56. В общем кадре подменяем логический размер,
            // иначе плашка растянется на весь экран и клип покажет только угол.
            let (ow, oh) = (cv.c.w, cv.c.h);
            let r = osd::rect(ow, oh, GEST_H);
            cv.c.w = r[2];
            cv.c.h = r[3];
            cv.ox = r[0];
            cv.oy = r[1];
            cv.set_clip(Some(r));
            sh.draw_osd(&mut cv);
            cv.set_clip(None);
            cv.ox = 0.0;
            cv.oy = 0.0;
            cv.c.w = ow;
            cv.c.h = oh;
        }
    };
    let mut buf = vec![0u8; (pw * ph * 4) as usize];
    let mut gfx = Gfx::new().expect("шрифты");
    let mut done = false;
    if gpu_explicit() {
        match GpuOff::new(pw, ph, &mut gfx).and_then(|mut off| off.frame(pw, ph, s, &mut gfx, |c| compose(c, &mut sh), &mut buf)) {
            Ok(()) => done = true,
            Err(e) => eprintln!("dump: GPU недоступен ({e}), рисуем на CPU"),
        }
    }
    if !done {
        let mut c = Canvas::new(&mut buf, pw, ph, s, &mut gfx);
        compose(&mut c, &mut sh);
    }
    let pm = Pixmap::from_vec(buf, tiny_skia::IntSize::from_wh(pw, ph).unwrap()).unwrap();
    pm.save_png(path).unwrap();
}

fn main() {
    if let Ok(p) = std::env::var("N9_DUMP") {
        return dump(&p);
    }
    let conn = Connection::connect_to_env().expect("нет Wayland");
    let (globals, mut eq) = registry_queue_init::<Wm>(&conn).expect("реестр");
    let qh = eq.handle();
    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor");
    let layer_shell = LayerShell::bind(&globals, &qh).expect("zwlr_layer_shell_v1");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm");
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let power_mgr: Option<ZwlrOutputPowerManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let tops_mgr: Option<ZwlrForeignToplevelManagerV1> = globals.bind(&qh, 1..=3, ()).ok();
    let abgr = shm.formats().contains(&wl_shm::Format::Abgr8888);

    // eventfd для пробуждения главного цикла из потоков
    let efd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    let wake: dbus::Wake = Arc::new(move || {
        let one: u64 = 1;
        unsafe { libc::write(efd, &one as *const u64 as *const _, 8) };
    });
    let (tx, rx): (_, Receiver<dbus::Ev>) = channel();
    let comp_tx = {
        let (tx, wake) = (tx.clone(), wake.clone());
        ui::tasks::comp_worker(move |cmd| {
            if matches!(cmd, ui::tasks::CompCmd::ToggleKeyboard | ui::tasks::CompCmd::SetScale(_)) {
                // К задачам отношения не имеет: запасной слой задач не открывать.
                return;
            }
            ui::tasks::comp_overview_unavailable();
            if cmd != ui::tasks::CompCmd::Show(false) {
                let _ = tx.send(dbus::Ev::Recents(true));
                wake();
            }
        })
    };
    let bus = dbus::start(tx, wake.clone());
    ui::set_menu_wake(wake.clone());

    let fast = Arc::new(AtomicBool::new(false));
    let w2 = wake.clone();
    let (status, status_nudge) = sys::start_poller(fast.clone(), move || w2());

    let home_layer = match std::env::var("N9_HOME_LAYER").as_deref() {
        Ok("bottom") => Layer::Bottom,
        _ => Layer::Background,
    };
    ui::tile_text::init_font_scale_from_env();
    let cfg = apps::load_config();
    let mut shell = Shell::new(apps::load(&cfg), &cfg);
    shell.restore_otg_at_start();
    shell.st = status.lock().unwrap().clone();
    let scale = std::env::var("N9_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.75);
    let mut gfx = Gfx::new().expect("шрифты");
    let gpu0 = if gpu_wanted() {
        let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
        match GpuWin::new(dpy, &mut gfx) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("n9-shell: GPU недоступен ({e}), wl_shm");
                None
            }
        }
    } else {
        eprintln!("n9-shell: cpu (N9_GPU=0)");
        None
    };
    let mut wm = Wm {
        last_close: None,
        closing: Vec::new(),
        registry: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output: OutputState::new(&globals, &qh),
        shm,
        compositor,
        layer_shell,
        viewporter,
        fsmgr,
        power_mgr,
        powers: Vec::new(),
        power_outs: Vec::new(),
        surfs: vec![],
        gfx,
        gpu0,
        scale,
        int_scale: 1,
        abgr,
        shell,
        home_layer,
        seat: None,
        touch: None,
        pointer: None,
        ptr_down: false,
        touch_src: None,
        tops_mgr,
        tops: vec![],
        new_tops: vec![],
        bus,
        comp_tx,
        cap: thumbs::Capture::new(globals.bind(&qh, 1..=1, ()).ok(), globals.bind(&qh, 1..=1, ()).ok(), globals.bind(&qh, 1..=1, ()).ok()),
        top_ctr: 0,
        fast,
        status_nudge,
        qh: qh.clone(),
        conn_ok: true,
        ti_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        ti: None,
        ti_entered: false,
        ti_pending: TiPending::default(),
        ti_applied: None,
        kb_demand: false,
        finger: false,
        warm_names: Vec::new(),
        warm_cursor: 0,
        warm_px: 0,
        warm_stall: 0,
        warm_ui_done: false,
        warm_apps: (0, 0),
        screen_on: true,
        status_at: Instant::now(),
        status_seen: false,
    };
    wm.shell.has_tops = wm.tops_mgr.is_some();
    let outs: Vec<wl_output::WlOutput> = wm.output.outputs().collect();
    for out in &outs {
        wm.bind_output_power(out, &qh);
    }
    wm.create(Kind::Home);
    wm.create(Kind::Bar);
    wm.create(Kind::Gest);
    if wm.bus.is_some() {
        wm.bus.as_ref().unwrap().refresh_notifs();
    }

    let mut soak = soak::Soak::from_env();
    // Пересканирование каталога приложений: inotify + дебаунс 1 с, без таймера.
    let mut app_watch = apps::Watcher::new(apps::app_dirs());
    // shell.toml пишут Настройки; stat на каждое пробуждение дешевле отдельного inotify.
    let cfg_mtime = || std::fs::metadata(apps::config_path()).and_then(|m| m.modified()).ok();
    let mut cfg_seen = cfg_mtime();
    loop {
        let _ = eq.flush();
        if eq.dispatch_pending(&mut wm).is_err() {
            break;
        }
        // события из потоков
        let mut woke = false;
        while let Ok(e) = rx.try_recv() {
            woke = true;
            match e {
                dbus::Ev::OpenShade => wm.shell.open_shade(),
                dbus::Ev::Home => wm.shell.go_home(),
                dbus::Ev::Super => wm.shell.super_home(),
                dbus::Ev::Osd(k, v) => wm.shell.show_osd(&k, v),
                dbus::Ev::Volume(v, m) => {
                    wm.shell.st.volume = v;
                    wm.shell.st.muted = m;
                    if !wm.shell.shade_open() {
                        wm.shell.show_osd("volume", v);
                    }
                    wm.shell.dirty |= D_SHADE;
                }
                dbus::Ev::NotifChanged => {
                    if let Some(b) = &wm.bus {
                        b.refresh_notifs()
                    }
                }
                dbus::Ev::Popup(n) => {
                    wm.shell.show_popup(n, Instant::now());
                }
                dbus::Ev::Notifs(v) => {
                    wm.shell.notifs = v;
                    wm.shell.has_notifd = true;
                    wm.shell.dirty |= D_SHADE | D_BAR;
                }
                dbus::Ev::Recents(open) => {
                    if open {
                        wm.shell.open_recents();
                    } else {
                        wm.shell.close_recents();
                    }
                }
                dbus::Ev::ToggleRecents => wm.shell.toggle_recents(),
                dbus::Ev::CloseLayer(layer) => match layer {
                    ui::desk_types::Layer::Shade => wm.shell.close_shade(),
                    ui::desk_types::Layer::Recents => wm.shell.close_recents(),
                },
            }
        }
        if let Some(bus) = &wm.bus {
            *bus.nav.lock().unwrap() = wm.shell.nav_snap();
        }
        // set_status → shade::on_poll открывает zbus. Не каждый pump: первое сразу, дальше woke или шторка раз в 3 с.
        let shade_due = wm.shell.shade_open() && wm.status_at.elapsed() >= Duration::from_secs(3);
        if wm.screen_on && (woke || !wm.status_seen || shade_due) {
            let polled = status.lock().unwrap().clone();
            wm.shell.set_status(polled);
            wm.status_at = Instant::now();
            wm.status_seen = true;
        }
        wm.shell.set_clock();
        if let Some(s) = soak.as_mut() {
            s.tick(&mut wm.shell, Instant::now());
        }
        wm.pump();
        wm.reap_closing(Instant::now());
        let _ = eq.flush();

        // 16 мс только на живую работу видимого слоя. Спрятанная шторка с D_SHADE таймаут не держит.
        let t = unsafe { libc::time(std::ptr::null_mut()) };
        let clock_ms = (((60 - t % 60) as i32) * 1000 + 50).min(60_000);
        let busy = wm.shell.anim_mask() != 0;
        let visible_dirty = wm.surfs.iter().any(|s| !s.parked && s.waiting.is_none() && wm.shell.dirty & s.kind.bit() != 0);
        let warm = wm.warm_pending() && !wm.finger && wm.screen_on;
        let deadline_ms = wm.shell.next_deadline().into_iter().chain(soak.as_ref().and_then(|s| s.deadline())).chain(wm.closing_deadline()).min().map(|d| d.saturating_duration_since(Instant::now()).as_millis() as i32 + 5);
        let mut timeout = idle_timeout_ms(wm.screen_on, busy, warm, visible_dirty, deadline_ms, clock_ms);
        // Шторка открыта: разбудить к on_poll, иначе в простое спим до минутной стрелки.
        if wm.screen_on && wm.shell.shade_open() {
            let elapsed = wm.status_at.elapsed().as_millis() as i32;
            timeout = timeout.min((3_000 - elapsed).max(1));
        }
        if let Some(w) = &app_watch {
            if let Some(ms) = w.remaining_ms(Instant::now()) {
                timeout = timeout.min(ms.max(1));
            }
        }
        if let Some(guard) = eq.prepare_read() {
            let wfd = wm.shell.desk_fd().unwrap_or(-1);
            let afd = app_watch.as_ref().map_or(-1, |w| w.fd());
            let mut fds = [
                libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: efd, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: wfd, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: afd, events: libc::POLLIN, revents: 0 },
            ];
            // fd < 0 poll пропускает сам
            let nfds: libc::nfds_t = 4;
            unsafe { libc::poll(fds.as_mut_ptr(), nfds, timeout) };
            if fds[1].revents != 0 {
                let mut buf = 0u64;
                unsafe { libc::read(efd, &mut buf as *mut u64 as *mut _, 8) };
                // eventfd будит и поток статуса (батарея, сеть): канал rx он не трогает, значит перечитать статус здесь.
                wm.status_seen = false;
                // и поток списков шторки: готовый список забрать сразу, а не следующим опросом
                wm.shell.menu_loaded();
            }
            if wfd >= 0 && fds[2].revents != 0 {
                wm.shell.desk_poll();
            }
            if afd >= 0 && fds[3].revents != 0 {
                if let Some(w) = app_watch.as_mut() {
                    w.drain(Instant::now());
                }
            }
            if fds[0].revents & libc::POLLIN != 0 {
                if guard.read().is_err() {
                    break;
                }
            } else {
                drop(guard);
            }
        }
        if let Some(w) = app_watch.as_mut() {
            if w.take_due(Instant::now()) {
                let fresh = apps::load(&apps::load_config());
                wm.shell.set_apps(fresh);
            }
        }
        let m = cfg_mtime();
        if m != cfg_seen {
            cfg_seen = m;
            wm.shell.set_desktop_mode(&apps::load_config().desktop_mode);
        }
        if eq.dispatch_pending(&mut wm).is_err() {
            break;
        }
    }
    let _ = wm.conn_ok;
    let _ = Mutex::new(0);
}

// ---------- обработчики sctk ----------
impl CompositorHandler for Wm {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        self.int_scale = f.max(1);
        self.shell.dirty |= D_ALL;
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, s: &wl_surface::WlSurface, _: u32) {
        if let Some(sf) = self.surfs.iter_mut().find(|x| x.layer.wl_surface() == s) {
            sf.waiting = None;
        }
        self.pump();
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Wm {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.bind_output_power(&output, qh);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Wm {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.surfs.retain(|s| s.layer.wl_surface() != layer.wl_surface());
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, c: LayerSurfaceConfigure, _: u32) {
        let mut home_size = None;
        // Если композитор не прислал размер (0) — берём из режима wl_output / масштаба, а не из константы.
        let (fb_w, fb_h) = self.known_screen().map(|(w, h)| (w.max(1) as u32, h.max(1) as u32)).unwrap_or_else(|| {
            n9_gfx::panel::logical_int(n9_gfx::panel::PANEL_W, n9_gfx::panel::PANEL_H, n9_gfx::panel::SCALE)
        });
        if let Some(sf) = self.surfs.iter_mut().find(|s| s.layer.wl_surface() == layer.wl_surface()) {
            if c.new_size.0 > 0 {
                sf.w = c.new_size.0;
            } else if sf.w == 0 {
                sf.w = fb_w;
            }
            if c.new_size.1 > 0 {
                sf.h = c.new_size.1;
            } else if sf.h == 0 {
                sf.h = fb_h;
            }
            sf.configured = true;
            if sf.kind == Kind::Home {
                home_size = Some((sf.w, sf.h));
            }
            self.shell.dirty |= sf.kind.bit();
        }
        if let Some((w, h)) = home_size {
            self.shell.set_screen((w as f32, h as f32));
        }
        self.pump();
    }
}

impl SeatHandler for Wm {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.ti.is_none() {
            if let Some(m) = &self.ti_mgr {
                self.ti = Some(m.get_text_input(&seat, qh, ()));
            }
        }
        self.seat = Some(seat);
    }
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch && self.touch.is_none() {
            self.touch = self.seat_state.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
        }
        self.seat = Some(seat);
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

impl TouchHandler for Wm {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, s: wl_surface::WlSurface, id: i32, pos: (f64, f64)) {
        self.t_down(&s, id, pos.0, pos.1);
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        self.t_up(id);
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, pos: (f64, f64)) {
        self.t_move(id, pos.0, pos.1);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.finger = false;
        self.touch_src = None;
        self.shell.touch_cancel();
        self.pump();
    }
}

impl PointerHandler for Wm {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let (x, y) = e.position;
            match e.kind {
                PointerEventKind::Press { button, .. } if button == 0x111 => {
                    let surface = e.surface.clone();
                    if self.kind_of(&surface).and_then(|k| k.src()) == Some(Src::Home) {
                        self.shell.desk_right(x as f32, y as f32);
                        self.pump();
                    }
                }
                PointerEventKind::Release { button, .. } if button == 0x111 => {}
                PointerEventKind::Press { .. } => {
                    self.ptr_down = true;
                    self.t_down(&e.surface.clone(), 0, x, y);
                }
                PointerEventKind::Release { .. } => {
                    self.ptr_down = false;
                    self.t_up(0);
                }
                PointerEventKind::Motion { .. } if self.ptr_down => self.t_move(0, x, y),
                PointerEventKind::Axis { vertical, .. } => {
                    if self.shell.desk_wheel(false, vertical.absolute as f32) {
                        self.pump();
                    }
                }
                _ => {}
            }
        }
    }
}

impl ShmHandler for Wm {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Wm {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

// ---------- масштаб ----------
impl Dispatch<wp_viewporter::WpViewporter, ()> for Wm {
    fn event(_: &mut Self, _: &wp_viewporter::WpViewporter, _: wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_viewport::WpViewport, ()> for Wm {
    fn event(_: &mut Self, _: &wp_viewport::WpViewport, _: wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fsm::WpFractionalScaleManagerV1, ()> for Wm {
    fn event(_: &mut Self, _: &fsm::WpFractionalScaleManagerV1, _: fsm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fs::WpFractionalScaleV1, ()> for Wm {
    fn event(wm: &mut Self, _: &fs::WpFractionalScaleV1, e: fs::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let fs::Event::PreferredScale { scale } = e {
            let s = scale as f64 / 120.0;
            if (s - wm.scale).abs() > 1e-6 {
                wm.scale = s;
                wm.shell.dirty |= D_ALL;
            }
        }
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for Wm {
    fn event(_: &mut Self, _: &ZwlrOutputPowerManagerV1, _: <ZwlrOutputPowerManagerV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwlrOutputPowerV1, ()> for Wm {
    fn event(wm: &mut Self, _: &ZwlrOutputPowerV1, ev: zwlr_output_power_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            zwlr_output_power_v1::Event::Mode { mode } => match mode {
                wayland_client::WEnum::Value(zwlr_output_power_v1::Mode::Off) => {
                    if wm.screen_on {
                        wm.status_nudge.screen(false);
                    }
                    wm.screen_on = false;
                }
                wayland_client::WEnum::Value(zwlr_output_power_v1::Mode::On) => {
                    if !wm.screen_on {
                        // поток статуса спал без тайм-аута: сразу перечитать батарею и прочее
                        wm.status_nudge.screen(true);
                        // DPMS мог не отдать frame callback: без сброса waiting второй буфер не создаём и UI замирает.
                        wm.screen_on = true;
                        for s in &mut wm.surfs {
                            s.waiting = None;
                        }
                        wm.status_seen = false;
                    }
                }
                _ => {}
            },
            zwlr_output_power_v1::Event::Failed => eprintln!("n9-shell: wlr-output-power: failed"),
            _ => {}
        }
    }
}

// ---------- foreign-toplevel ----------
impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Wm {
    fn event(wm: &mut Self, _: &ZwlrForeignToplevelManagerV1, e: ftm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ftm::Event::Toplevel { toplevel } => {
                wm.top_ctr += 1;
                let n = wm.top_ctr;
                wm.new_tops.push(TopEnt { h: toplevel, info: Top { id: n, seq: n, ..Default::default() } });
            }
            ftm::Event::Finished => {
                wm.tops_mgr = None;
                wm.tops.clear();
                wm.sync_tops();
            }
            _ => {}
        }
    }
    event_created_child!(Wm, ZwlrForeignToplevelManagerV1, [
        ftm::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}
impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Wm {
    fn event(wm: &mut Self, h: &ZwlrForeignToplevelHandleV1, e: fth::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // ищем в готовых, затем в новых
        let (list_is_new, idx) = match wm.tops.iter().position(|t| &t.h == h) {
            Some(i) => (false, i),
            None => match wm.new_tops.iter().position(|t| &t.h == h) {
                Some(i) => (true, i),
                None => return,
            },
        };
        let ent = if list_is_new { &mut wm.new_tops[idx] } else { &mut wm.tops[idx] };
        match e {
            fth::Event::Title { title } => ent.info.title = title,
            fth::Event::AppId { app_id } => prelaunch::on_app_id(&mut ent.info, app_id),
            fth::Event::State { state } => {
                let st: Vec<u32> = state.chunks_exact(4).map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]])).collect();
                ent.info.minimized = st.contains(&1);
                let act = st.contains(&2);
                if act && !ent.info.activated {
                    wm.top_ctr += 1;
                    ent.info.seq = wm.top_ctr;
                }
                ent.info.activated = act;
            }
            fth::Event::Done => {
                if list_is_new {
                    let e = wm.new_tops.remove(idx);
                    wm.tops.push(e);
                }
                wm.sync_tops();
            }
            fth::Event::Closed => {
                if list_is_new {
                    wm.new_tops.remove(idx);
                } else {
                    wm.tops.remove(idx);
                    wm.sync_tops();
                }
            }
            _ => {}
        }
    }
}

delegate_compositor!(Wm);
delegate_output!(Wm);
delegate_shm!(Wm);
delegate_seat!(Wm);
delegate_touch!(Wm);
delegate_pointer!(Wm);
delegate_layer!(Wm);
delegate_registry!(Wm);

// ---------- text-input-v3 (ввод в поиск от экранной клавиатуры) ----------
impl Dispatch<tim::ZwpTextInputManagerV3, ()> for Wm {
    fn event(_: &mut Self, _: &tim::ZwpTextInputManagerV3, _: tim::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ti::ZwpTextInputV3, ()> for Wm {
    fn event(wm: &mut Self, _: &ti::ZwpTextInputV3, e: ti::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ti::Event::Enter { .. } => {
                wm.ti_entered = true;
                wm.ti_applied = None;
                wm.sync_text();
            }
            ti::Event::Leave { .. } => {
                wm.ti_entered = false;
                wm.ti_applied = None;
            }
            ti::Event::PreeditString { text, .. } => wm.ti_pending.preedit = Some(text.unwrap_or_default()),
            ti::Event::CommitString { text } => wm.ti_pending.commit = Some(text.unwrap_or_default()),
            ti::Event::DeleteSurroundingText { before_length, after_length } => wm.ti_pending.del = Some((before_length, after_length)),
            ti::Event::Done { .. } => {
                let p = std::mem::take(&mut wm.ti_pending);
                // порядок по протоколу: удаление, вставка, preedit
                if let Some((b, a)) = p.del {
                    wm.shell.text_event(TextEv::Delete(b, a));
                }
                if let Some(t) = p.commit {
                    if !t.is_empty() {
                        wm.shell.text_event(TextEv::Commit(t));
                    }
                }
                wm.shell.text_event(TextEv::Preedit(p.preedit.unwrap_or_default()));
                wm.ti_applied = None; // подтвердить новый surrounding_text
                wm.pump();
            }
            _ => {}
        }
    }
}

/// Геометрия layer-shell: якоря, размер, exclusive, margin (top, right, bottom, left), пустой ввод.
#[derive(Clone, Copy)]
struct Place {
    anchor: Anchor,
    size: (u32, u32),
    excl: i32,
    margin: (i32, i32, i32, i32),
    /// Касания сквозь слой (пустой input region).
    pass: bool,
}

/// Как сегодняшний показ: шторка на весь экран, OSD с отступом 40, popup под баром.
fn shown_place(kind: Kind) -> Place {
    let all = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    match kind {
        Kind::Home => Place { anchor: all, size: (0, 0), excl: -1, margin: (0, 0, 0, 0), pass: false },
        Kind::Bar => Place {
            anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            size: (0, BAR_H as u32),
            excl: BAR_H as i32,
            margin: (0, 0, 0, 0),
            pass: false,
        },
        // exclusive -1: полоса всегда у кромки экрана, под клавиатурой, а не над ней.
        // Место под неё окнам держит композитор (n9-comp shell::layout::reserve_gesture_bar).
        Kind::Gest => Place {
            anchor: Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            size: (0, GEST_H as u32),
            excl: -1,
            margin: (0, 0, 0, 0),
            pass: false,
        },
        Kind::Shade | Kind::Recents => Place { anchor: all, size: (0, 0), excl: -1, margin: (0, 0, 0, 0), pass: false },
        // Низ по центру, над полоской жестов (см. osd::rect): не закрывает часы и дату стола.
        Kind::Osd => Place {
            anchor: Anchor::BOTTOM,
            size: (osd::W as u32, osd::H as u32),
            excl: 0,
            // Над панелью кнопок: она exclusive -1 и зону не резервирует.
            margin: (0, 0, (GEST_H + osd::BOTTOM_GAP) as i32, 0),
            pass: true,
        },
        Kind::Popup => Place {
            anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            size: (0, POP_H as u32),
            excl: -1,
            margin: (BAR_H as i32, 0, 0, 0),
            pass: false,
        },
    }
}

/// Скрытый слой: exclusive 0, ввод пустой, margin за экран. Якоря полноэкранных фиксируем,
/// чтобы exclusive 0 не сжал буфер до usable-зоны в момент следующего показа.
fn hidden_place(kind: Kind, w: i32, h: i32) -> Place {
    let mut p = shown_place(kind);
    p.excl = 0;
    p.pass = true;
    p.margin = park_margin(kind.tag(), w, h);
    if matches!(kind, Kind::Shade | Kind::Recents) {
        let w = w.max(1);
        let h = h.max(1);
        p.anchor = Anchor::TOP | Anchor::LEFT;
        p.size = (w as u32, h as u32);
    }
    p
}

/// Сдвиг скрытого слоя за экран: (top, right, bottom, left), логические px.
/// `shade`/`recents`: большой отрицательный top и bottom = -top, высота при якорях сверху и снизу не меняется.
/// `osd`/`popup`: только отрицательный top (высота и так фиксирована).
fn park_margin(kind_tag: &str, w: i32, h: i32) -> (i32, i32, i32, i32) {
    let w = if w < 1 { 1 } else { w };
    let h = if h < 1 { 1 } else { h };
    debug_assert!(w >= 1);
    // Двойная высота: слой выше экрана даже с отступом exclusive-зоны бара.
    let up = h.saturating_mul(2);
    match kind_tag {
        "popup" | "bar" => (-up, 0, 0, 0),
        "osd" | "gest" => (0, 0, -up, 0),
        _ => (-up, 0, up, 0),
    }
}

/// Пока callback не вернулся — второй буфер не создаём.
/// `waiting_ms == Some(_)` значит ждём, даже если прошло 401 или 5000 мс.
/// Погасший экран не рисуем.
fn should_paint(configured: bool, waiting_ms: Option<u64>, dirty: bool, screen_on: bool) -> bool {
    configured && dirty && screen_on && waiting_ms.is_none()
}

/// 16 мс только если экран включён и есть живая работа (анимация, прогрев, грязь ВИДИМОГО слоя).
/// Иначе сон до минутной стрелки или дедлайна OSD, не 16.
/// `clock_ms` и `deadline_ms` уже посчитаны вызывающим (`deadline_ms == None` — дедлайна нет).
/// Дедлайн ≤ 5 мс — уже наступил (`+ 5` у вызывающего): ~5 мс только при живой работе.
fn idle_timeout_ms(screen_on: bool, busy: bool, warm: bool, visible_dirty: bool, deadline_ms: Option<i32>, clock_ms: i32) -> i32 {
    let live = screen_on && (busy || warm || visible_dirty);
    let base = if live { 16 } else { clock_ms };
    let Some(d) = deadline_ms else { return base };
    if d <= 5 {
        return if live { 5 } else { base };
    }
    base.min(d)
}

/// Пустой список — не будить: прогревать нечего. stall ≥ 8 тоже конец.
fn warm_is_pending(stall: u8, names_empty: bool, cursor: usize, names_len: usize) -> bool {
    stall < 8 && !names_empty && cursor < names_len
}

/// Пути значков `.desktop` — те же строки, что `Cv::app_icon_c` отдаёт в атлас.
fn icon_warm_list(apps: &[apps::App], icons: &mut icons::IconCache) -> Vec<String> {
    let mut v = Vec::new();
    for a in apps {
        let Some(p) = icons.path(&a.icon) else { continue };
        if v.iter().any(|s| s == &p) {
            continue;
        }
        v.push(p);
    }
    v
}

/// round(393*2.75)=1081, а в выводе 1080. Каждая сторона отдельно: если результат отличается от режима wl_output
/// не более чем на 1 px, берём ровно размер вывода (полоса на всю ширину получает 1080, а не 1081).
fn buffer_px(lw: f64, lh: f64, s: f64, out: Option<(i32, i32)>) -> (u32, u32) {
    let (mut pw, mut ph) = ((lw * s).round() as u32, (lh * s).round() as u32);
    if let Some((ow, oh)) = out {
        if ow > 0 && (pw as i32 - ow).abs() <= 1 {
            pw = ow as u32;
        }
        if oh > 0 && (ph as i32 - oh).abs() <= 1 {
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
        assert_eq!(buffer_px(393.0, 30.0, 2.75, Some((1080, 2244))), (1080, 83));
        assert_eq!(buffer_px(300.0, 400.0, 2.75, Some((1080, 2244))), (825, 1100));
    }
}

#[cfg(test)]
mod idle_tests {
    use super::{idle_timeout_ms, park_margin, should_paint, warm_is_pending};

    #[test]
    fn shade_parks_above_without_changing_span() {
        let (t, r, b, l) = park_margin("shade", 393, 816);
        assert_eq!((r, l), (0, 0));
        assert_eq!(t, -1632);
        assert_eq!(t + b, 0);
        assert!(t <= -816);
        assert_eq!(park_margin("recents", 393, 816), (t, r, b, l));
        assert_eq!(park_margin("home", 393, 816), (t, r, b, l));
    }

    #[test]
    fn osd_and_popup_only_move_up() {
        assert_eq!(park_margin("osd", 240, 56), (0, 0, -112, 0));
        assert_eq!(park_margin("popup", 393, 96), (-192, 0, 0, 0));
        assert_eq!(park_margin("bar", 393, 30), (-60, 0, 0, 0));
        assert_eq!(park_margin("gest", 393, 20), (0, 0, -40, 0));
    }

    #[test]
    fn non_positive_size_still_moves() {
        assert_eq!(park_margin("shade", 0, -5), (-2, 0, 2, 0));
        assert_eq!(park_margin("nope", 1, 1), (-2, 0, 2, 0));
    }

    #[test]
    fn paint_waits_configure_and_frame_callback() {
        assert!(!should_paint(false, None, true, true));
        assert!(!should_paint(true, None, false, true));
        assert!(should_paint(true, None, true, true));
        assert!(!should_paint(true, Some(0), true, true));
        assert!(!should_paint(true, Some(400), true, true));
        assert!(!should_paint(true, Some(401), true, true));
        assert!(!should_paint(true, Some(5_000), true, true));
        assert!(!should_paint(true, None, true, false));
        assert!(!should_paint(false, Some(500), true, true));
    }

    #[test]
    fn idle_timeout_is_not_16_without_visible_work() {
        assert_ne!(idle_timeout_ms(false, true, true, true, None, 30_000), 16);
        assert_eq!(idle_timeout_ms(false, true, true, true, None, 30_000), 30_000);
        assert_eq!(idle_timeout_ms(true, false, false, false, None, 30_000), 30_000);
        assert_eq!(idle_timeout_ms(true, true, false, false, None, 30_000), 16);
        assert_eq!(idle_timeout_ms(true, false, true, false, None, 30_000), 16);
        assert_eq!(idle_timeout_ms(true, false, false, true, None, 30_000), 16);
        let near = idle_timeout_ms(true, false, false, false, Some(40), 30_000);
        assert_eq!(near, 40);
        assert_ne!(near, 16);
        assert_eq!(idle_timeout_ms(true, false, false, false, Some(5), 30_000), 30_000);
        assert_eq!(idle_timeout_ms(true, true, false, false, Some(5), 30_000), 5);
        assert_eq!(idle_timeout_ms(false, true, true, true, Some(5), 30_000), 30_000);
    }

    #[test]
    fn warm_empty_list_does_not_pend() {
        assert!(!warm_is_pending(0, true, 0, 0));
        assert!(!warm_is_pending(8, false, 0, 3));
        assert!(!warm_is_pending(0, false, 3, 3));
        assert!(warm_is_pending(0, false, 1, 3));
    }
}
