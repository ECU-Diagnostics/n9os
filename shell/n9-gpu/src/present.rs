//! Показ кадров: окно Wayland (wl_egl_window + EGL-поверхность), offscreen-цель (FBO), учёт повреждений
//! по возрасту буфера, расчёт физического размера буфера, PNG-дамп.
//!
//! Порядок кадра для окна (его ведёт интегратор в n9-gfx/wl.rs):
//! 1. по frame-callback: `surf.begin()` -> `Target` + возраст буфера; `DamageTracker::plan` -> что перерисовать;
//! 2. рисование (`Gpu::render`);
//! 3. ПЕРЕД `swap` -- `wl_surface.frame()` (новый колбэк), `wp_viewport.set_destination(лог. размер)`,
//!    `set_buffer_scale(1)`: коммит поверхности делает сам Mesa внутри eglSwapBuffers;
//! 4. `surf.swap(&damage)` (swap interval 0, не блокирует на vsync -- темп задают frame callbacks).

use crate::api::{RectPx, Target};
use crate::ctx::*;
use std::ffi::c_void;
use std::num::NonZeroU32;

// ---------- размер буфера ----------

/// Масштаб из wp_fractional_scale_v1 (в 120-х долях) -> f64.
pub fn scale_from_120(v: u32) -> f64 {
    v as f64 / 120.0
}

/// Физический размер буфера: round(логический * масштаб), но если разница с режимом выхода <= 1 пиксель --
/// ровно размер выхода (393*2.75 = 1080.75 -> 1081, а нужно 1080). `out` -- размер режима вывода с учётом поворота.
pub fn buffer_px(lw: f64, lh: f64, scale: f64, out: Option<(i32, i32)>) -> (u32, u32) {
    let (mut pw, mut ph) = ((lw * scale).round() as u32, (lh * scale).round() as u32);
    if let Some((ow, oh)) = out {
        if ow > 0 && oh > 0 && (pw as i32 - ow).abs() <= 1 && (ph as i32 - oh).abs() <= 1 {
            pw = ow as u32;
            ph = oh as u32;
        }
    }
    (pw, ph)
}

// ---------- повреждения и возраст буфера ----------

const MAX_RECTS: usize = 8;

fn bbox(r: &[RectPx]) -> RectPx {
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for q in r {
        x0 = x0.min(q.x);
        y0 = y0.min(q.y);
        x1 = x1.max(q.right());
        y1 = y1.max(q.bottom());
    }
    RectPx::new(x0, y0, x1 - x0, y1 - y0)
}

/// Что надо перерисовать в буфере данного возраста.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Весь кадр (возраст неизвестен/слишком большой/первый кадр).
    Full,
    /// Только эти прямоугольники (уже обрезаны по размеру, не пусты, не больше `MAX_RECTS`).
    Partial(Vec<RectPx>),
}

impl Plan {
    /// Список для scissor/damage; для Full -- весь размер.
    pub fn rects(&self, w: u32, h: u32) -> Vec<RectPx> {
        match self {
            Plan::Full => vec![RectPx::new(0, 0, w as i32, h as i32)],
            Plan::Partial(v) => v.clone(),
        }
    }
}

/// Площадь плана в пикселях: сумма `w*h` прямоугольников `Partial`
/// (пересечения не вычитаются — трекер убирает только полностью вложенные).
/// `Full` размер буфера не хранит, поэтому это `u64::MAX`, а не площадь экрана.
pub fn plan_pixels(plan: &Plan) -> u64 {
    match plan {
        Plan::Full => u64::MAX,
        Plan::Partial(v) => v.iter().map(|r| r.w.max(0) as u64 * r.h.max(0) as u64).sum(),
    }
}

/// История повреждений последних кадров. Буфер возраста k лишён изменений последних k-1 кадров.
pub struct DamageTracker {
    w: i32,
    h: i32,
    /// hist[0] -- повреждение предыдущего кадра.
    hist: std::collections::VecDeque<Option<Vec<RectPx>>>, // None = «весь кадр»
    max_age: usize,
}

impl DamageTracker {
    pub fn new(w: u32, h: u32) -> DamageTracker {
        DamageTracker { w: w as i32, h: h as i32, hist: Default::default(), max_age: 4 }
    }
    /// Сменился размер/поверхность -- история недействительна.
    pub fn reset(&mut self, w: u32, h: u32) {
        self.w = w as i32;
        self.h = h as i32;
        self.hist.clear();
    }
    fn clamp(&self, r: &[RectPx]) -> Vec<RectPx> {
        let full = RectPx::new(0, 0, self.w, self.h);
        r.iter().map(|q| q.intersect(&full)).filter(|q| !q.is_empty()).collect()
    }
    fn shrink(mut v: Vec<RectPx>) -> Vec<RectPx> {
        if v.len() > MAX_RECTS {
            v = vec![bbox(&v)];
        }
        v
    }

    /// План для нового кадра: `age` -- eglQuery BUFFER_AGE (0 = содержимое не определено), `damage` -- изменения
    /// этого кадра относительно предыдущего (пусто = ничего не менялось; для «всё» передайте `None`).
    /// Запоминает кадр в истории.
    pub fn plan(&mut self, age: u32, damage: Option<&[RectPx]>) -> Plan {
        let cur = damage.map(|d| self.clamp(d));
        self.hist.push_front(cur.clone());
        self.hist.truncate(self.max_age);
        let k = age as usize;
        if age == 0 || cur.is_none() || k > self.hist.len() {
            return Plan::Full;
        }
        // текущий кадр + последние k-1 предыдущих
        let mut acc: Vec<RectPx> = Vec::new();
        for h in self.hist.iter().take(k) {
            match h {
                None => return Plan::Full,
                Some(v) => acc.extend_from_slice(v),
            }
        }
        // слить полностью вложенные
        let mut out: Vec<RectPx> = Vec::new();
        for r in acc {
            if out.iter().any(|o| o.intersect(&r) == r) {
                continue;
            }
            out.retain(|o| r.intersect(o) != *o);
            out.push(r);
        }
        Plan::Partial(Self::shrink(out))
    }

    /// Кадр, который сейчас лежит в буфере этого возраста. Звать сразу после `plan` этого кадра:
    /// `hist[age]` — то, что было записано для кадра, уже сидящего в back-буфере.
    /// `Some` — его прямоугольники (пустой вектор: шлейфа нет). `None` — тот кадр был «весь буфер»
    /// или его уже вытеснили из истории: перекрашивать всё.
    pub fn buffer_frame(&self, age: u32) -> Option<Vec<RectPx>> {
        if age == 0 {
            return Some(Vec::new());
        }
        match self.hist.get(age as usize) {
            Some(Some(v)) => Some(v.clone()),
            Some(None) => None,
            None if age as usize >= self.max_age => None,
            None => Some(Vec::new()),
        }
    }
}

/// Слить повреждения кадра. Соседние (пересечение или зазор ≤ 1 px по обеим осям) склеиваются в bbox,
/// итог не длиннее 8 прямоугольников. Покрытие строго больше 70% площади буфера — один прямоугольник
/// на весь буфер. Пустой вход — пустой выход («ничего не менялось»).
pub fn coalesce_rects(rects: &[RectPx], pw: u32, ph: u32) -> Vec<RectPx> {
    let full = RectPx::new(0, 0, pw as i32, ph as i32);
    let full_area = (pw as u64).saturating_mul(ph as u64);
    if full_area == 0 {
        return Vec::new();
    }
    let mut rs: Vec<RectPx> = Vec::with_capacity(rects.len());
    for r in rects {
        let q = r.intersect(&full);
        if q.is_empty() {
            continue;
        }
        if rect_area(q).saturating_mul(10) > full_area.saturating_mul(7) {
            return vec![full];
        }
        rs.push(q);
    }
    if rs.is_empty() {
        return rs;
    }
    let n = rs.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut rank = vec![0u8; n];
    const CELL: i32 = 64;
    let mut grid: std::collections::HashMap<(i32, i32), Vec<usize>> = std::collections::HashMap::new();
    for i in 0..n {
        let r = rs[i];
        let x0 = (r.x - 1).div_euclid(CELL);
        let y0 = (r.y - 1).div_euclid(CELL);
        let x1 = r.right().div_euclid(CELL);
        let y1 = r.bottom().div_euclid(CELL);
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                let mates = {
                    let bucket = grid.entry((cx, cy)).or_default();
                    let mates = bucket.clone();
                    bucket.push(i);
                    mates
                };
                for j in mates {
                    if rects_near(rs[i], rs[j]) {
                        uf_union(&mut parent, &mut rank, i, j);
                    }
                }
            }
        }
    }
    let mut acc: Vec<Option<RectPx>> = vec![None; n];
    for i in 0..n {
        let root = uf_find(&mut parent, i);
        let next = match acc[root] {
            Some(u) => union_rect(u, rs[i]),
            None => rs[i],
        };
        acc[root] = Some(next);
    }
    let mut v: Vec<RectPx> = acc.into_iter().flatten().collect();
    if v.len() > 64 {
        v = band_merge(&v, 8);
    }
    while v.len() > MAX_RECTS {
        let (i, j) = tightest_pair(&v);
        let u = union_rect(v[i], v[j]);
        v[i] = u;
        v.swap_remove(j);
    }
    if union_area(&v).saturating_mul(10) > full_area.saturating_mul(7) {
        return vec![full];
    }
    v.sort_by(|a, b| (a.y, a.x, a.w, a.h).cmp(&(b.y, b.x, b.w, b.h)));
    v
}

fn rect_area(r: RectPx) -> u64 {
    r.w.max(0) as u64 * r.h.max(0) as u64
}

fn union_rect(a: RectPx, b: RectPx) -> RectPx {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.right().max(b.right());
    let y1 = a.bottom().max(b.bottom());
    RectPx::new(x0, y0, x1 - x0, y1 - y0)
}

/// Соседи: пересекаются или зазор не больше 1 px и по x, и по y (вплотную, не «та же строка далеко»).
fn rects_near(a: RectPx, b: RectPx) -> bool {
    let x_gap = if a.right() < b.x {
        b.x - a.right()
    } else if b.right() < a.x {
        a.x - b.right()
    } else {
        0
    };
    let y_gap = if a.bottom() < b.y {
        b.y - a.bottom()
    } else if b.bottom() < a.y {
        a.y - b.bottom()
    } else {
        0
    };
    x_gap <= 1 && y_gap <= 1
}

fn uf_find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn uf_union(parent: &mut [usize], rank: &mut [u8], a: usize, b: usize) {
    let mut a = uf_find(parent, a);
    let mut b = uf_find(parent, b);
    if a == b {
        return;
    }
    if rank[a] < rank[b] {
        std::mem::swap(&mut a, &mut b);
    }
    parent[b] = a;
    if rank[a] == rank[b] {
        rank[a] = rank[a].saturating_add(1);
    }
}

fn tightest_pair(v: &[RectPx]) -> (usize, usize) {
    let mut best = (0usize, 1usize);
    let mut best_waste = i64::MAX;
    for i in 0..v.len() {
        for j in (i + 1)..v.len() {
            let waste = rect_area(union_rect(v[i], v[j])) as i64 - rect_area(v[i]) as i64 - rect_area(v[j]) as i64;
            if waste < best_waste {
                best_waste = waste;
                best = (i, j);
            }
        }
    }
    best
}

/// Много разрозненных прямоугольников — не больше `bands` горизонтальных полос.
fn band_merge(v: &[RectPx], bands: usize) -> Vec<RectPx> {
    if v.is_empty() {
        return Vec::new();
    }
    let mut s = v.to_vec();
    s.sort_by_key(|r| r.y);
    let n = s.len();
    let bands = bands.max(1).min(n);
    let mut out = Vec::with_capacity(bands);
    for b in 0..bands {
        let i0 = b * n / bands;
        let i1 = (b + 1) * n / bands;
        let mut u = s[i0];
        for r in &s[i0 + 1..i1] {
            u = union_rect(u, *r);
        }
        out.push(u);
    }
    out
}

fn union_area(rs: &[RectPx]) -> u64 {
    if rs.is_empty() {
        return 0;
    }
    let mut ys: Vec<i32> = Vec::with_capacity(rs.len() * 2);
    for r in rs {
        ys.push(r.y);
        ys.push(r.bottom());
    }
    ys.sort_unstable();
    ys.dedup();
    let mut total = 0u64;
    for w in ys.windows(2) {
        let (y0, y1) = (w[0], w[1]);
        if y1 <= y0 {
            continue;
        }
        let mut xs: Vec<(i32, i32)> = Vec::new();
        for r in rs {
            if r.y <= y0 && r.bottom() >= y1 {
                xs.push((r.x, r.right()));
            }
        }
        xs.sort_unstable();
        let mut covered = 0i64;
        let mut cur: Option<(i32, i32)> = None;
        for (x0, x1) in xs {
            if x1 <= x0 {
                continue;
            }
            cur = Some(match cur {
                Some((l, r)) if x0 <= r => (l, r.max(x1)),
                Some((l, r)) => {
                    covered += (r - l) as i64;
                    (x0, x1)
                }
                None => (x0, x1),
            });
        }
        if let Some((l, r)) = cur {
            covered += (r - l) as i64;
        }
        total += covered as u64 * (y1 - y0) as u64;
    }
    total
}

/// Прямоугольники (левый верх) -> массив EGL (x, y, w, h от НИЖНЕГО левого угла).
pub fn damage_to_egl(rects: &[RectPx], h: u32) -> Vec<i32> {
    let mut v = Vec::with_capacity(rects.len() * 4);
    for r in rects {
        v.extend_from_slice(&[r.x, h as i32 - (r.y + r.h), r.w, r.h]);
    }
    v
}

// ---------- окно Wayland ----------

/// EGL-поверхность окна. Размер -- ФИЗИЧЕСКИЕ пиксели (см. `buffer_px`).
pub struct WinSurface {
    gpu: GpuCtx,
    win: *mut c_void,
    surf: *mut c_void,
    w: u32,
    h: u32,
    interval_set: bool,
    damage_fn: Option<SwapDamageFn>,
    age_ext: bool,
    pub tracker: DamageTracker,
}

impl WinSurface {
    /// `wl_surface` -- сырой `struct wl_surface*`. Одна `GpuCtx` может иметь много `WinSurface`.
    pub fn new(gpu: &GpuCtx, wl_surface: *mut c_void, w: u32, h: u32) -> Result<WinSurface> {
        if gpu.platform() != Platform::Wayland {
            return err("WinSurface: контекст не wayland");
        }
        if wl_surface.is_null() || w == 0 || h == 0 {
            return err("WinSurface: нулевая поверхность или размер");
        }
        unsafe {
            let win = {
                let f = gpu.wl_egl_fns()?;
                (f.create)(wl_surface, w as i32, h as i32)
            };
            if win.is_null() {
                return err("wl_egl_window_create -> NULL");
            }
            let surf = gpu.create_window_surface(win);
            if surf.is_null() {
                let e = gpu.egl_error();
                (gpu.wl_egl_fns()?.destroy)(win);
                return err(format!("eglCreateWindowSurface: 0x{e:x}"));
            }
            Ok(WinSurface {
                gpu: gpu.clone(),
                win,
                surf,
                w,
                h,
                interval_set: false,
                damage_fn: if gpu.has_display_ext("EGL_KHR_swap_buffers_with_damage") || gpu.has_display_ext("EGL_EXT_swap_buffers_with_damage") {
                    gpu.swap_with_damage_fn()
                } else {
                    None
                },
                age_ext: gpu.has_display_ext("EGL_EXT_buffer_age"),
                tracker: DamageTracker::new(w, h),
            })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }
    pub fn has_buffer_age(&self) -> bool {
        self.age_ext
    }
    pub fn has_swap_damage(&self) -> bool {
        self.damage_fn.is_some()
    }

    /// Изменить размер (физические px). Сбрасывает историю повреждений. Применится к следующему буферу.
    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        if w == 0 || h == 0 {
            return err("resize: нулевой размер");
        }
        if (w, h) == (self.w, self.h) {
            return Ok(());
        }
        unsafe { (self.gpu.wl_egl_fns()?.resize)(self.win, w as i32, h as i32, 0, 0) };
        self.w = w;
        self.h = h;
        self.tracker.reset(w, h);
        Ok(())
    }

    /// Привязать поверхность и вернуть цель + возраст буфера (0, если расширения нет -- перерисовывать всё).
    pub fn begin(&mut self) -> Result<(Target, u32)> {
        self.gpu.bind_surface(self.surf)?;
        if !self.interval_set {
            // Mesa wayland: interval 0 -- не ждать frame-callback внутри swap, темп задаём сами
            unsafe { self.gpu.swap_interval(0) };
            self.interval_set = true;
        }
        let age = if self.age_ext {
            unsafe { self.gpu.query_surface(self.surf, EGL_BUFFER_AGE_EXT) }.unwrap_or(0).max(0) as u32
        } else {
            0
        };
        Ok((Target { fbo: None, w: self.w, h: self.h }, age))
    }

    /// Показать кадр. `damage` -- прямоугольники (левый верх); пусто/нет расширения -> весь буфер.
    pub fn swap(&mut self, damage: &[RectPx]) -> Result<()> {
        self.gpu.bind_surface(self.surf)?;
        let full = [RectPx::new(0, 0, self.w as i32, self.h as i32)];
        let d: Vec<RectPx> = {
            let c: Vec<RectPx> = damage.iter().map(|r| r.intersect(&full[0])).filter(|r| !r.is_empty()).collect();
            if c.is_empty() { full.to_vec() } else { c }
        };
        let ok = unsafe {
            match self.damage_fn {
                Some(f) => {
                    let e = damage_to_egl(&d, self.h);
                    f(self.gpu.0.dpy, self.surf, e.as_ptr(), d.len() as i32) != 0
                }
                None => self.gpu.swap(self.surf),
            }
        };
        if ok {
            Ok(())
        } else {
            err(format!("eglSwapBuffers: 0x{:x}", self.gpu.egl_error()))
        }
    }
}

impl Drop for WinSurface {
    fn drop(&mut self) {
        unsafe {
            self.gpu.forget_current_if(self.surf);
            self.gpu.destroy_surface(self.surf);
            if let Ok(f) = self.gpu.wl_egl_fns() {
                (f.destroy)(self.win);
            }
        }
    }
}

// ---------- offscreen ----------

/// Цель в видеопамяти без окна (renderbuffer RGBA8 в FBO): тесты и N9_DUMP.
pub struct Offscreen {
    gpu: GpuCtx,
    fbo: u32,
    rbo: u32,
    w: u32,
    h: u32,
}

impl Offscreen {
    pub fn new(gpu: &GpuCtx, w: u32, h: u32) -> Result<Offscreen> {
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return err("Offscreen: плохой размер");
        }
        gpu.bind_none()?;
        let g = &gpu.0.gl;
        unsafe {
            let (mut fbo, mut rbo) = (0u32, 0u32);
            (g.gen_fbo)(1, &mut fbo);
            (g.gen_rbo)(1, &mut rbo);
            (g.bind_rbo)(GL_RENDERBUFFER, rbo);
            (g.rbo_storage)(GL_RENDERBUFFER, GL_RGBA8, w as i32, h as i32);
            (g.bind_fbo)(GL_FRAMEBUFFER, fbo);
            (g.fbo_rbo)(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, rbo);
            let st = (g.check_fbo)(GL_FRAMEBUFFER);
            let ge = (g.get_error)();
            if st != GL_FRAMEBUFFER_COMPLETE || ge != 0 {
                (g.bind_fbo)(GL_FRAMEBUFFER, 0);
                (g.del_fbo)(1, &fbo);
                (g.del_rbo)(1, &rbo);
                return err(format!("Offscreen FBO: status 0x{st:x}, glError 0x{ge:x}"));
            }
            Ok(Offscreen { gpu: gpu.clone(), fbo, rbo, w, h })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// Привязать FBO и вернуть цель для `Gpu::render`.
    pub fn begin(&mut self) -> Result<Target> {
        self.gpu.bind_none()?;
        unsafe { (self.gpu.0.gl.bind_fbo)(GL_FRAMEBUFFER, self.fbo) };
        Ok(Target { fbo: NonZeroU32::new(self.fbo).map(glow::NativeFramebuffer), w: self.w, h: self.h })
    }

    /// Прочитать пиксели: RGBA8, строки сверху вниз, альфа premultiplied (как в буфере).
    pub fn read_rgba(&mut self) -> Result<Vec<u8>> {
        self.gpu.bind_none()?;
        let g = &self.gpu.0.gl;
        let (w, h) = (self.w as usize, self.h as usize);
        let mut raw = vec![0u8; w * h * 4];
        unsafe {
            (g.bind_fbo)(GL_FRAMEBUFFER, self.fbo);
            (g.finish)();
            (g.read_pixels)(0, 0, w as i32, h as i32, GL_RGBA, GL_UNSIGNED_BYTE, raw.as_mut_ptr() as *mut c_void);
            let ge = (g.get_error)();
            if ge != 0 {
                return err(format!("glReadPixels: 0x{ge:x}"));
            }
        }
        let mut out = vec![0u8; raw.len()];
        for y in 0..h {
            out[y * w * 4..(y + 1) * w * 4].copy_from_slice(&raw[(h - 1 - y) * w * 4..(h - y) * w * 4]);
        }
        Ok(out)
    }

    /// N9_DUMP: сохранить кадр в PNG (альфа переводится в прямую, как делает CPU-дамп tiny-skia).
    pub fn save_png(&mut self, path: &str) -> Result<()> {
        let px = self.read_rgba()?;
        write_png(path, self.w, self.h, &px)
    }
}

impl Drop for Offscreen {
    fn drop(&mut self) {
        let g = &self.gpu.0.gl;
        unsafe {
            let _ = self.gpu.bind_none();
            (g.bind_fbo)(GL_FRAMEBUFFER, 0);
            (g.del_fbo)(1, &self.fbo);
            (g.del_rbo)(1, &self.rbo);
        }
    }
}

/// PNG из premultiplied RGBA8 (сверху вниз).
pub fn write_png(path: &str, w: u32, h: u32, premul_rgba: &[u8]) -> Result<()> {
    let mut data = premul_rgba.to_vec();
    for p in data.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let file = std::fs::File::create(path).map_err(|e| GpuError(format!("{path}: {e}")))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| GpuError(e.to_string()))?;
    wr.write_image_data(&data).map_err(|e| GpuError(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_snaps_to_output() {
        assert_eq!(buffer_px(393.0, 851.0, 2.75, None), (1081, 2340));
        assert_eq!(buffer_px(393.0, 851.0, 2.75, Some((1080, 2340))), (1080, 2340));
        assert_eq!(buffer_px(400.0, 800.0, 2.75, Some((1080, 2340))), (1100, 2200));
        assert_eq!(scale_from_120(330), 2.75);
    }

    #[test]
    fn egl_damage_flips_y() {
        let v = damage_to_egl(&[RectPx::new(10, 0, 5, 20)], 100);
        assert_eq!(v, vec![10, 80, 5, 20]);
    }

    #[test]
    fn tracker_ages() {
        let mut t = DamageTracker::new(100, 100);
        let a = RectPx::new(0, 0, 10, 10);
        let b = RectPx::new(50, 50, 10, 10);
        // первый кадр: возраст 0 -> всё
        assert_eq!(t.plan(0, Some(&[a])), Plan::Full);
        // возраст 1 = тот же буфер -> только текущее повреждение
        assert_eq!(t.plan(1, Some(&[b])), Plan::Partial(vec![b]));
        // возраст 2 -> текущее + прошлое
        let c = RectPx::new(20, 20, 5, 5);
        match t.plan(2, Some(&[c])) {
            Plan::Partial(v) => {
                assert!(v.contains(&c) && v.contains(&b) && v.len() == 2);
            }
            p => panic!("{p:?}"),
        }
        // возраст больше истории -> всё
        assert_eq!(t.plan(9, Some(&[c])), Plan::Full);
        // «всё» в прошлом кадре
        t.plan(1, None);
        assert_eq!(t.plan(2, Some(&[a])), Plan::Full);
        // клип по размеру
        let mut t = DamageTracker::new(100, 100);
        t.plan(0, None);
        assert_eq!(t.plan(1, Some(&[RectPx::new(90, 90, 50, 50)])), Plan::Partial(vec![RectPx::new(90, 90, 10, 10)]));
    }

    #[test]
    fn tracker_merges_many() {
        let mut t = DamageTracker::new(1000, 1000);
        t.plan(0, None);
        let many: Vec<RectPx> = (0..20).map(|i| RectPx::new(i * 40, 0, 10, 10)).collect();
        match t.plan(1, Some(&many)) {
            Plan::Partial(v) => assert_eq!(v.len(), 1),
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn partial_plan_pixels_match_damage() {
        let mut t = DamageTracker::new(200, 200);
        let small = RectPx::new(4, 6, 3, 5);
        // возраст 0 — содержимое буфера неизвестно, план всегда полный
        assert_eq!(t.plan(0, Some(&[small])), Plan::Full);
        assert_eq!(plan_pixels(&Plan::Full), u64::MAX);
        let p = t.plan(1, Some(&[small]));
        assert!(matches!(p, Plan::Partial(_)), "{p:?}");
        assert_eq!(plan_pixels(&p), 3 * 5);
        // возраст 2: текущий damage плюс предыдущий (small), они не пересекаются
        let hist = RectPx::new(40, 50, 7, 2);
        let p2 = t.plan(2, Some(&[hist]));
        match &p2 {
            Plan::Partial(v) => {
                assert!(v.contains(&hist) && v.contains(&small), "{v:?}");
                assert_eq!(plan_pixels(&p2), 3 * 5 + 7 * 2);
            }
            Plan::Full => panic!("ожидался частичный план"),
        }
        // в буфере age=2 лежит кадр ещё на шаг раньше — его damage тоже можно спросить
        assert_eq!(t.buffer_frame(2), Some(vec![small]));
        assert_eq!(t.buffer_frame(0), Some(vec![]));
    }

    #[test]
    fn coalesce_neighbors_cap_and_coverage() {
        let a = RectPx::new(0, 0, 10, 10);
        let b = RectPx::new(10, 0, 10, 10);
        assert_eq!(coalesce_rects(&[a, b], 100, 100), vec![RectPx::new(0, 0, 20, 10)]);
        // зазор 2 px — не соседи
        let c = RectPx::new(12, 0, 10, 10);
        let two = coalesce_rects(&[a, c], 100, 100);
        assert_eq!(two.len(), 2);
        // ровно 70% не схлопываем, строго больше — весь буфер
        assert_eq!(coalesce_rects(&[RectPx::new(0, 0, 70, 100)], 100, 100), vec![RectPx::new(0, 0, 70, 100)]);
        assert_eq!(coalesce_rects(&[RectPx::new(0, 0, 71, 100)], 100, 100), vec![RectPx::new(0, 0, 100, 100)]);
        assert!(coalesce_rects(&[], 100, 100).is_empty());
        let many: Vec<RectPx> = (0..9).map(|i| RectPx::new(i * 20, 0, 4, 4)).collect();
        let m = coalesce_rects(&many, 400, 400);
        assert!(m.len() <= 8 && !m.is_empty(), "{m:?}");
        assert_ne!(m, vec![RectPx::new(0, 0, 400, 400)]);
        for src in &many {
            assert!(m.iter().any(|o| o.x <= src.x && o.y <= src.y && o.right() >= src.right() && o.bottom() >= src.bottom()), "{src:?} не покрыт {m:?}");
        }
    }
}
