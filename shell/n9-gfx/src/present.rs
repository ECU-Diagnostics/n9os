//! Показ кадров: общий для всех клиентов «презентер» поверхности. Окно рисуется либо видеокартой
//! (EGL через n9-gpu, `GpuWin`), либо в wl_shm (CPU). Выбор: `N9_GPU` (по умолчанию включено, `0` -- CPU);
//! при любой ошибке инициализации вызывающий остаётся на shm и пишет причину в лог.
//!
//! Для клиентов с собственным Wayland-кодом: `gpu_wanted()`, `GpuWin::new(display_ptr, gfx)`, затем на каждый кадр
//! `GpuWin::render(wl_surface_ptr, pw, ph, scale, gfx, |canvas| рисуем, || frame()/viewport)`.

use crate::canvas::{Canvas, Gfx};
use n9_gpu::ctx::GpuCtx;
use n9_gpu::present::{coalesce_rects, DamageTracker, Offscreen, Plan, WinSurface};
use n9_gpu::{Gpu, RectPx};
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

/// Включён ли GPU-путь в окнах (N9_GPU != 0).
pub fn gpu_wanted() -> bool {
    std::env::var("N9_GPU").map(|v| v != "0").unwrap_or(true)
}

/// Для N9_DUMP/тестов на ПК: GPU только по явному N9_GPU=1 (чтобы случайно не занять видеокарту ПК).
pub fn gpu_explicit() -> bool {
    std::env::var("N9_GPU").map(|v| v == "1").unwrap_or(false)
}

/// Физический размер буфера (привязка к режиму выхода: 393*2.75 -> 1080, а не 1081).
pub use n9_gpu::present::buffer_px;

/// GPU-презентер окон Wayland.
pub struct GpuWin {
    ctx: GpuCtx,
    gpu: Rc<RefCell<Gpu>>,
    surf: Option<(usize, WinSurface)>,
    /// Последний `render` дошёл до успешного swap (тогда же звался `pre_swap`).
    swapped: bool,
}

impl GpuWin {
    pub fn new(wl_display: *mut c_void, gfx: &mut Gfx) -> Result<GpuWin, String> {
        gfx.enable_gpu()?;
        let ctx = GpuCtx::new_wayland(wl_display).map_err(|e| e.to_string())?;
        ctx.bind_none().map_err(|e| e.to_string())?;
        let mut gpu = Gpu::new(ctx.glow_context())?;
        gpu.set_texture_source(gfx.gpu.as_ref().unwrap().source());
        eprintln!("n9-gfx backend: gpu ({})", ctx.gl_renderer());
        Ok(GpuWin { ctx, gpu: Rc::new(RefCell::new(gpu)), surf: None, swapped: false })
    }

    /// Ещё одно окно того же процесса: общий EGL-контекст и Gpu (шейдеры, атласы), своя EGL-поверхность.
    pub fn sibling(&self) -> GpuWin {
        GpuWin { ctx: self.ctx.clone(), gpu: self.gpu.clone(), surf: None, swapped: false }
    }

    /// Был ли на последнем `render` реальный swap (и значит вызов `pre_swap` с frame callback).
    pub fn presented(&self) -> bool {
        self.swapped
    }

    pub fn renderer(&self) -> String {
        self.ctx.gl_renderer()
    }

    /// Освободить EGL-поверхность (вызывать ДО уничтожения wl_surface окна, если окно создаётся заново).
    pub fn drop_surface(&mut self) {
        self.surf = None;
    }

    /// Один кадр. `draw` рисует в Canvas; `pre_swap` вызывается ПЕРЕД eglSwapBuffers (frame callback, viewport):
    /// коммит поверхности делает сам Mesa внутри swap.
    ///
    /// `pre_swap` зовётся только вместе со swap. Пустой damage (ни примитивов, ни clear) — `Ok(())`
    /// без swap и без `pre_swap`: пустой кадр не шлём, frame callback остаётся на вызывающем.
    /// Если вызывающий на `Ok` всегда ставит «ждём callback», клиент зависнет — смотрите `presented`.
    /// `textures-not-ready` — тоже без swap и без касания EGL-поверхности.
    pub fn render(
        &mut self,
        wl_surface: *mut c_void,
        pw: u32,
        ph: u32,
        scale: f32,
        gfx: &mut Gfx,
        draw: impl FnOnce(&mut Canvas),
        pre_swap: impl FnOnce(),
    ) -> Result<(), String> {
        self.swapped = false;
        // Текстуры не готовы: не создаём wl_egl_window и не делаем begin/swap.
        if !gfx.frame_textures_ready() {
            return Err(String::from("textures-not-ready"));
        }
        let key = wl_surface as usize;
        match &mut self.surf {
            Some((k, ws)) if *k == key => {
                if ws.size() != (pw, ph) {
                    ws.resize(pw, ph).map_err(|e| e.to_string())?;
                }
            }
            _ => {
                self.surf = None;
                let ws = WinSurface::new(&self.ctx, wl_surface, pw, ph).map_err(|e| e.to_string())?;
                self.surf = Some((key, ws));
            }
        }
        let ws = &mut self.surf.as_mut().unwrap().1;
        let t0 = std::time::Instant::now();
        let (target, age) = ws.begin().map_err(|e| e.to_string())?;
        let (cmds, damage) = {
            let mut c = Canvas::new_rec(pw, ph, scale, gfx);
            draw(&mut c);
            let damage = c.take_damage();
            (c.take_cmds(), damage)
        };
        let t1 = std::time::Instant::now();
        // Ничего не менялось: не swap и не pre_swap. Frame callback вызывающий ставит сам,
        // и только если `presented()` — иначе колбэка не будет и клиент встанет.
        if !damage_presents(damage.is_empty()) {
            return Ok(());
        }
        let plan = ws.tracker.plan(age, Some(&damage));
        let rects = present_rects(&ws.tracker, &plan, age, pw, ph);
        if !damage_presents(rects.is_empty()) {
            return Ok(());
        }
        // Заливки blit — в очередь только вместе с реальным показом.
        if let Some(st) = gfx.gpu.as_mut() {
            st.commit_blit_uploads();
        }
        self.gpu.borrow_mut().render(&target, &cmds, &rects);
        if stats::finish() {
            // замер: дождаться реального исполнения на GPU, чтобы swap мерил только саму подачу
            use glow::HasContext;
            unsafe { self.gpu.borrow().gl().finish() };
        }
        let t2 = std::time::Instant::now();
        pre_swap();
        let r = ws.swap(&rects).map_err(|e| e.to_string());
        stats::frame(t1 - t0, t2 - t1, t2.elapsed(), cmds.len());
        self.swapped = r.is_ok();
        r
    }
}

/// Пустой список прямоугольников — не кадр: ни swap, ни `pre_swap`.
fn damage_presents(rects_empty: bool) -> bool {
    !rects_empty
}

/// Прямоугольники для `Gpu::render` и swap: план трекера, а для частичного плана ещё и кадр,
/// который уже лежит в буфере этого возраста (шлейф исчезнувших примитивов). Полный план не трогаем.
fn present_rects(tracker: &DamageTracker, plan: &Plan, age: u32, pw: u32, ph: u32) -> Vec<RectPx> {
    let mut rects = plan.rects(pw, ph);
    if matches!(plan, Plan::Full) {
        return rects;
    }
    match tracker.buffer_frame(age) {
        None => vec![RectPx::new(0, 0, pw as i32, ph as i32)],
        Some(extra) => {
            rects.extend(extra);
            coalesce_rects(&rects, pw, ph)
        }
    }
}

/// Offscreen-рендер кадра в RGBA (premultiplied): N9_DUMP в GPU-режиме и стенд сравнения.
pub struct GpuOff {
    ctx: GpuCtx,
    gpu: Gpu,
    off: Offscreen,
}

impl GpuOff {
    pub fn new(pw: u32, ph: u32, gfx: &mut Gfx) -> Result<GpuOff, String> {
        gfx.enable_gpu()?;
        let ctx = GpuCtx::new_offscreen().map_err(|e| e.to_string())?;
        let off = Offscreen::new(&ctx, pw, ph).map_err(|e| e.to_string())?;
        let mut gpu = Gpu::new(ctx.glow_context())?;
        gpu.set_texture_source(gfx.gpu.as_ref().unwrap().source());
        Ok(GpuOff { ctx, gpu, off })
    }
    pub fn renderer(&self) -> String {
        self.ctx.gl_renderer()
    }
    /// Нарисовать кадр и записать пиксели в `out` (pw*ph*4).
    /// Offscreen (N9_DUMP) читает весь кадр, damage не режет: порядок строк RGBA сверху вниз тот же.
    pub fn frame(&mut self, pw: u32, ph: u32, scale: f32, gfx: &mut Gfx, draw: impl FnOnce(&mut Canvas), out: &mut [u8]) -> Result<(), String> {
        let cmds = {
            let mut c = Canvas::new_rec(pw, ph, scale, gfx);
            draw(&mut c);
            c.take_cmds()
        };
        let t = self.off.begin().map_err(|e| e.to_string())?;
        if let Some(st) = gfx.gpu.as_mut() {
            st.commit_blit_uploads();
        }
        // пустой damage = вся цель; частичный scissor испортил бы дамп
        self.gpu.render(&t, &cmds, &[]);
        let px = self.off.read_rgba().map_err(|e| e.to_string())?;
        out[..px.len()].copy_from_slice(&px);
        Ok(())
    }
}

/// Меняет местами R и B в каждом пикселе (RGBA <-> BGRA). Нужен, когда композитор не объявляет
/// wl_shm Abgr8888 (KWin): тогда шлём Argb8888 и переставляем каналы прямо перед attach/commit.
/// Буфер после этого не читаем (кадр целиком перерисовывается заново).
pub fn swap_rb(buf: &mut [u8]) {
    for p in buf.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
}

#[cfg(test)]
mod damage_presents_tests {
    use super::damage_presents;

    #[test]
    fn empty_damage_is_not_a_frame() {
        assert!(!damage_presents(true), "пустой damage — не кадр");
        assert!(damage_presents(false));
    }
}

#[cfg(test)]
mod swap_rb_tests {
    use super::swap_rb;

    #[test]
    fn swaps_and_roundtrips() {
        let mut b = [1u8, 2, 3, 4, 10, 20, 30, 40, 9];
        swap_rb(&mut b[..8]);
        assert_eq!(b, [3, 2, 1, 4, 30, 20, 10, 40, 9]);
        swap_rb(&mut b[..8]);
        assert_eq!(b, [1, 2, 3, 4, 10, 20, 30, 40, 9]);
    }
}

#[cfg(test)]
mod present_rects_tests {
    use super::present_rects;
    use n9_gpu::present::{plan_pixels, DamageTracker, Plan};
    use n9_gpu::RectPx;

    fn covers(outer: RectPx, inner: RectPx) -> bool {
        outer.x <= inner.x && outer.y <= inner.y && outer.right() >= inner.right() && outer.bottom() >= inner.bottom()
    }

    #[test]
    fn age0_is_full_partial_unions_previous_frame() {
        let mut t = DamageTracker::new(100, 100);
        let small = RectPx::new(2, 3, 4, 5);
        let plan0 = t.plan(0, Some(&[small]));
        assert!(matches!(plan0, Plan::Full));
        assert_eq!(plan_pixels(&plan0), u64::MAX);
        assert_eq!(present_rects(&t, &plan0, 0, 100, 100), vec![RectPx::new(0, 0, 100, 100)]);

        // age=1: план — только текущий дальний прямоугольник, буфер ещё хранит small.
        let far = RectPx::new(80, 70, 6, 6);
        let plan1 = t.plan(1, Some(&[far]));
        assert!(matches!(plan1, Plan::Partial(_)), "{plan1:?}");
        assert_eq!(plan_pixels(&plan1), 6 * 6);
        let rects = present_rects(&t, &plan1, 1, 100, 100);
        assert!(rects.iter().any(|r| covers(*r, small)), "шлейф {small:?} не покрыт {rects:?}");
        assert!(rects.iter().any(|r| covers(*r, far)), "текущий {far:?} не покрыт {rects:?}");
        let area: u64 = rects.iter().map(|r| r.w as u64 * r.h as u64).sum();
        assert!(area < 100 * 100, "частичный показ не должен быть всем буфером: {rects:?}");
        assert_ne!(rects, vec![RectPx::new(0, 0, 100, 100)]);
    }

    #[test]
    fn full_history_marker_repaints_buffer() {
        let mut t = DamageTracker::new(100, 100);
        t.plan(1, None);
        let small = RectPx::new(1, 1, 2, 2);
        let plan = t.plan(1, Some(&[small]));
        assert!(matches!(plan, Plan::Partial(_)));
        assert_eq!(present_rects(&t, &plan, 1, 100, 100), vec![RectPx::new(0, 0, 100, 100)]);
    }
}

/// `N9_STATS=1`: сводка кадров раз в 2 с в `$XDG_RUNTIME_DIR/n9-gfx-stats.log` (запись/GPU/swap, мкс).
mod stats {
    use std::{cell::RefCell, io::Write, time::{Duration, Instant}};

    #[derive(Default)]
    struct Acc { n: u32, rec: u64, gpu: u64, swap: u64, max: u64, cmds: usize, start: Option<Instant> }

    thread_local! {
        static ACC: RefCell<Option<Acc>> = RefCell::new(std::env::var_os("N9_STATS").map(|_| Acc::default()));
    }

    pub fn finish() -> bool {
        thread_local!(static F: bool = std::env::var("N9_STATS").map(|v| v == "finish").unwrap_or(false));
        F.with(|f| *f)
    }

    pub fn frame(rec: Duration, gpu: Duration, swap: Duration, cmds: usize) {
        ACC.with(|a| {
            let mut a = a.borrow_mut();
            let Some(a) = a.as_mut() else { return };
            let us = |d: Duration| d.as_micros() as u64;
            a.n += 1;
            a.rec += us(rec);
            a.gpu += us(gpu);
            a.swap += us(swap);
            a.max = a.max.max(us(rec + gpu + swap));
            a.cmds = a.cmds.max(cmds);
            let start = *a.start.get_or_insert_with(Instant::now);
            if start.elapsed() < Duration::from_secs(2) {
                return;
            }
            let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
            let exe = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{dir}/n9-gfx-stats.log")) {
                let n = a.n as u64;
                let _ = writeln!(f, "{exe} 2s: frames={} rec={}us gpu={}us swap={}us max={}us cmds={}", a.n, a.rec / n, a.gpu / n, a.swap / n, a.max, a.cmds);
            }
            *a = Acc { start: Some(Instant::now()), ..Acc::default() };
        });
    }
}
