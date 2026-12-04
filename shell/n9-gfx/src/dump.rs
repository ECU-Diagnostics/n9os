//! Режим N9_DUMP и Harness: рендер App в PNG и прогон событий без Wayland.
//!
//! N9_DUMP=файл.png [N9_SCALE=2.75] [N9_SIZE=1080x2244 (по умолчанию панель 1080×2244) или N9_PANEL_H=2244] [N9_EVENTS="tap:200,300;wait:300;drag:200,600,200,200;text:привет"]

use crate::app::{App, Ctx};
use crate::canvas::{Canvas, Gfx};
use crate::event::Event;
use crate::gesture::Gesture;
use tiny_skia::Pixmap;

pub struct Harness {
    pub app: Box<dyn App>,
    pub ctx: Ctx,
    pub gfx: Gfx,
    pub gesture: Gesture,
    pw: u32,
    ph: u32,
    buf: Vec<u8>,
    clock: u64,
    goff: Option<crate::present::GpuOff>,
}

impl Harness {
    /// Физический размер pw×ph при масштабе scale.
    pub fn new(app: Box<dyn App>, pw: u32, ph: u32, scale: f32) -> Result<Harness, String> {
        Self::new_with(app, pw, ph, scale, crate::present::gpu_explicit())
    }

    /// `gpu` -- рисовать видеокартой (offscreen EGL); при ошибке инициализации -- CPU и строка в stderr.
    pub fn new_with(app: Box<dyn App>, pw: u32, ph: u32, scale: f32, gpu: bool) -> Result<Harness, String> {
        let mut ctx = Ctx::new(pw as f32 / scale, ph as f32 / scale, scale);
        ctx.now = 1_000_000;
        let mut h = Harness {
            app,
            ctx,
            gfx: Gfx::new()?,
            gesture: Gesture::new(),
            pw,
            ph,
            buf: vec![0x7f; (pw * ph * 4) as usize],
            clock: 1_000_000,
            goff: None,
        };
        if gpu {
            match crate::present::GpuOff::new(pw, ph, &mut h.gfx) {
                Ok(g) => {
                    eprintln!("n9-gfx backend: gpu ({})", g.renderer());
                    h.goff = Some(g);
                }
                Err(e) => eprintln!("n9-gfx backend: shm-fallback (GPU недоступен: {e})"),
            }
        }
        if h.goff.is_none() {
            eprintln!("n9-gfx backend: cpu");
        }
        h.app.init(&mut h.ctx);
        let e = Event::Resize { w: h.ctx.w, h: h.ctx.h, scale };
        h.app.event(e, &mut h.ctx);
        Ok(h)
    }

    pub fn event(&mut self, e: Event) {
        self.ctx.now = self.clock;
        if self.app.event(e, &mut self.ctx) {
            self.ctx.dirty = true;
        }
    }

    fn feed(&mut self, evs: Vec<Event>) {
        for e in evs {
            self.event(e);
        }
    }

    /// Касание-тап в точке (dp).
    pub fn tap(&mut self, x: f32, y: f32) {
        let mut out = Vec::new();
        self.gesture.down(x, y, self.clock, self.clock, &mut out);
        self.feed(std::mem::take(&mut out));
        self.advance(60);
        self.gesture.up(x, y, self.clock, &mut out);
        self.feed(out);
    }

    /// Нажатие и удержание (до LongPress).
    pub fn long_press(&mut self, x: f32, y: f32) {
        let mut out = Vec::new();
        self.gesture.down(x, y, self.clock, self.clock, &mut out);
        self.feed(std::mem::take(&mut out));
        self.advance(self.gesture.long_press_ms + 50);
        self.gesture.poll(self.clock, &mut out);
        self.gesture.up(x, y, self.clock, &mut out);
        self.feed(out);
    }

    /// Перетаскивание за ms миллисекунд шагами по 16 мс; конечная скорость определяет флинг.
    pub fn drag(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, ms: u64) {
        let mut out = Vec::new();
        self.gesture.down(x0, y0, self.clock, self.clock, &mut out);
        self.feed(std::mem::take(&mut out));
        let steps = (ms / 16).max(2);
        for i in 1..=steps {
            self.clock += 16;
            let t = i as f32 / steps as f32;
            self.gesture.motion(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, self.clock, &mut out);
            self.feed(std::mem::take(&mut out));
        }
        self.gesture.up(x1, y1, self.clock, &mut out);
        self.feed(out);
    }

    /// Прокрутить время на ms: тики анимации, пока приложение просит.
    pub fn wait(&mut self, ms: u64) {
        let mut left = ms;
        while left > 0 {
            let dt = left.min(16);
            left -= dt;
            self.clock += dt;
            self.ctx.now = self.clock;
            let due: Vec<u32> = self.ctx.timers.iter().filter(|t| t.0 <= self.clock).map(|t| t.1).collect();
            self.ctx.timers.retain(|t| t.0 > self.clock);
            for id in due {
                self.event(Event::Timer(id));
            }
            if self.ctx.anim {
                self.ctx.anim = false;
                self.event(Event::Tick { dt });
            }
        }
    }

    fn advance(&mut self, ms: u64) {
        self.clock += ms;
        self.ctx.now = self.clock;
    }

    fn draw_frame(&mut self) {
        self.ctx.now = self.clock;
        self.ctx.dirty = false;
        if let Some(g) = &mut self.goff {
            let (app, ctx) = (&mut self.app, &mut self.ctx);
            let r = g.frame(self.pw, self.ph, ctx.scale, &mut self.gfx, |c| app.draw(c, ctx), &mut self.buf);
            if let Err(e) = r {
                eprintln!("n9-gfx: GPU-кадр не удался ({e}), дальше CPU");
                self.goff = None;
            } else {
                return;
            }
        }
        let mut c = Canvas::new(&mut self.buf, self.pw, self.ph, self.ctx.scale, &mut self.gfx);
        self.app.draw(&mut c, &mut self.ctx);
    }

    pub fn render(&mut self) -> Pixmap {
        self.draw_frame();
        Pixmap::from_vec(self.buf.clone(), tiny_skia::IntSize::from_wh(self.pw, self.ph).unwrap()).unwrap()
    }

    pub fn save_png(&mut self, path: &str) -> Result<(), String> {
        // без копии буфера кадра (экономит 10 МБ пика): буфер временно уходит в Pixmap и возвращается
        self.draw_frame();
        let size = tiny_skia::IntSize::from_wh(self.pw, self.ph).ok_or("размер")?;
        let pm = Pixmap::from_vec(std::mem::take(&mut self.buf), size).ok_or("буфер")?;
        let r = pm.save_png(path).map_err(|e| e.to_string());
        self.buf = pm.take();
        r
    }
}

/// Скрипт событий N9_EVENTS: tap:x,y | long:x,y | drag:x0,y0,x1,y1[,ms] | wait:ms | text:строка | key:keysym
pub fn run_script(h: &mut Harness, script: &str) {
    for cmd in script.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, args) = cmd.split_once(':').unwrap_or((cmd, ""));
        let n: Vec<f32> = args.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        match name {
            "tap" if n.len() >= 2 => h.tap(n[0], n[1]),
            "long" if n.len() >= 2 => h.long_press(n[0], n[1]),
            "drag" if n.len() >= 4 => h.drag(n[0], n[1], n[2], n[3], n.get(4).copied().unwrap_or(200.0) as u64),
            "wait" if !n.is_empty() => h.wait(n[0] as u64),
            "text" => h.event(Event::Commit(args.to_string())),
            "key" if !n.is_empty() => h.event(Event::Key { sym: n[0] as u32, pressed: true, text: None }),
            _ => eprintln!("N9_EVENTS: не понял «{cmd}»"),
        }
    }
}

pub fn dump_env(app: Box<dyn App>, path: &str) -> Result<(), String> {
    let scale = crate::panel::dump_scale();
    let (pw, ph) = crate::panel::dump_size();
    let mut h = Harness::new(app, pw, ph, scale)?;
    if let Ok(s) = std::env::var("N9_EVENTS") {
        run_script(&mut h, &s);
    }
    h.wait(16);
    if let Some(n) = std::env::var("N9_BENCH").ok().and_then(|s| s.parse::<u32>().ok()) {
        let t = std::time::Instant::now();
        for _ in 0..n {
            h.render();
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let rss = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS")).map(|l| l.to_string()))
            .unwrap_or_default();
        eprintln!("bench: {ms:.3} ms/кадр ({pw}x{ph}), {rss}");
    }
    h.save_png(path)
}

/// Сводка попиксельного сравнения двух кадров RGBA (байты буфера как есть, без перестановки каналов).
/// `changed` — пиксели, где хотя бы один канал отличается больше чем на 2.
/// `max_channel` — наибольшая |Δ| по R,G,B,A среди всех пикселей, включая отличия ≤ 2.
/// `total` — число пикселей w·h.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxDiff {
    pub changed: u64,
    pub total: u64,
    pub max_channel: u8,
}

/// Сравнивает два буфера RGBA длины w·h·4. Не рисует и не читает окружение.
pub fn diff_rgba(a: &[u8], b: &[u8], w: u32, h: u32) -> Result<PxDiff, String> {
    let total = (w as u64)
        .checked_mul(h as u64)
        .and_then(|n| if n.checked_mul(4).is_some() { Some(n) } else { None })
        .ok_or_else(|| format!("размер {w}×{h} не помещается в длину буфера"))?;
    let need = total * 4;
    if a.len() as u64 != need || b.len() as u64 != need {
        return Err(format!("длина RGBA {}/{} байт, ожидалось {w}×{h}×4 = {need}", a.len(), b.len()));
    }
    let mut changed = 0u64;
    let mut max_channel = 0u8;
    for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let mut over = false;
        for i in 0..4 {
            let d = pa[i].abs_diff(pb[i]);
            if d > max_channel {
                max_channel = d;
            }
            if d > 2 {
                over = true;
            }
        }
        if over {
            changed += 1;
        }
    }
    Ok(PxDiff { changed, total, max_channel })
}

#[cfg(test)]
mod tests {
    use super::diff_rgba;

    #[test]
    fn diff_rgba_tolerance_and_length() {
        let (w, h) = (2u32, 2u32);
        let a = vec![10u8; 16];
        let same = diff_rgba(&a, &a, w, h).unwrap();
        assert_eq!(same.changed, 0);
        assert_eq!(same.total, 4);
        assert_eq!(same.max_channel, 0);

        let mut by10 = a.clone();
        by10[4] = 20; // один пиксель, канал R, |Δ| = 10
        let d10 = diff_rgba(&a, &by10, w, h).unwrap();
        assert_eq!(d10.changed, 1);
        assert_eq!(d10.max_channel, 10);

        let mut by1 = a.clone();
        by1[7] = 9; // |Δ| = 1 не считается
        let d1 = diff_rgba(&a, &by1, w, h).unwrap();
        assert_eq!(d1.changed, 0);
        assert_eq!(d1.max_channel, 1);

        let mut by2 = a.clone();
        by2[0] = 12; // ровно 2 — ещё допуск
        assert_eq!(diff_rgba(&a, &by2, w, h).unwrap().changed, 0);
        let mut by3 = a.clone();
        by3[0] = 13; // 3 — уже пиксель
        assert_eq!(diff_rgba(&a, &by3, w, h).unwrap().changed, 1);

        assert!(diff_rgba(&a, &a[..15], w, h).is_err());
    }
}
