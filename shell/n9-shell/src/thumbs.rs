// Миниатюры окон для экрана задач.
//
// Снимок каждого окна берётся протоколами ext-foreign-toplevel-list-v1 +
// ext-image-capture-source-v1 (источник «окно») + ext-image-copy-capture-v1 и ТОЛЬКО пока открыт
// экран задач: `begin` при открытии, `cancel` при закрытии. В простое здесь нет ни таймеров, ни работы.
//
// Память: не больше MAX_JOBS снимков одновременно в полном размере окна (shm-пул живёт, пока идёт
// копирование), результат сразу переводится в размер колодца карточки и хранится не более MAX_THUMBS штук.
//
// Если композитор не даёт нужных глобалов (n9-comp пока даёт только источник «выход»), `available()`
// == false и экран задач рисует значки приложений вместо снимков.
use crate::{Wm, ui::Top};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use std::collections::{HashMap, VecDeque};
use tiny_skia::Pixmap;
use wayland_client::{
    event_created_child,
    protocol::{wl_buffer, wl_shm},
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols::ext::{
    foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1::{self as eth, ExtForeignToplevelHandleV1},
        ext_foreign_toplevel_list_v1::{self as etl, ExtForeignToplevelListV1},
    },
    image_capture_source::v1::client::{
        ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
        ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1::{self as ecf, ExtImageCopyCaptureFrameV1},
        ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
        ext_image_copy_capture_session_v1::{self as ecs, ExtImageCopyCaptureSessionV1},
    },
};

/// Сколько карточек получает снимок за одно открытие.
pub const MAX_THUMBS: usize = 8;
/// Одновременно идущих копирований (каждое держит буфер в размер окна, ~10 МБ).
pub const MAX_JOBS: usize = 2;
/// Окно больше этого (px по стороне) — не снимаем (защита от гигантских буферов).
const MAX_SIDE: u32 = 4096;

// ---------- чистая часть (тесты) ----------

/// Подгон «cover» с выравниванием по верху (интересна верхняя часть приложения), углы скруглены под лунку.
pub fn fit_cover(src: &Pixmap, dw: u32, dh: u32) -> Option<Pixmap> {
    if dw < 2 || dh < 2 || src.width() == 0 || src.height() == 0 {
        return None;
    }
    let mut out = Pixmap::new(dw, dh)?;
    let k = (dw as f32 / src.width() as f32).max(dh as f32 / src.height() as f32);
    let ox = (dw as f32 - src.width() as f32 * k) / 2.0;
    let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
    out.draw_pixmap(0, 0, src.as_ref(), &paint, tiny_skia::Transform::from_translate(ox, 0.0).pre_scale(k, k), None);
    Some(out)
}

/// Раскладка байтов пикселя в wl_shm (little endian слов).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Px {
    /// B G R A
    Argb,
    /// B G R x
    Xrgb,
    /// R G B A
    Abgr,
    /// R G B x
    Xbgr,
}

pub fn px_of(f: wl_shm::Format) -> Option<Px> {
    match f {
        wl_shm::Format::Argb8888 => Some(Px::Argb),
        wl_shm::Format::Xrgb8888 => Some(Px::Xrgb),
        wl_shm::Format::Abgr8888 => Some(Px::Abgr),
        wl_shm::Format::Xbgr8888 => Some(Px::Xbgr),
        _ => None,
    }
}

/// Предпочтение формата из объявленных композитором: без альфы надёжнее (окно непрозрачно).
pub fn pick_format(offered: &[wl_shm::Format]) -> Option<wl_shm::Format> {
    for want in [wl_shm::Format::Xrgb8888, wl_shm::Format::Argb8888, wl_shm::Format::Xbgr8888, wl_shm::Format::Abgr8888] {
        if offered.contains(&want) {
            return Some(want);
        }
    }
    None
}

/// Байты shm-буфера -> Pixmap (premultiplied RGBA). Для x-форматов альфа = 255.
pub fn to_pixmap(buf: &[u8], w: u32, h: u32, stride: usize, px: Px) -> Option<Pixmap> {
    if w == 0 || h == 0 || stride < w as usize * 4 || buf.len() < stride * (h as usize - 1) + w as usize * 4 {
        return None;
    }
    let mut pm = Pixmap::new(w, h)?;
    let out = pm.data_mut();
    for y in 0..h as usize {
        let row = &buf[y * stride..y * stride + w as usize * 4];
        let dst = &mut out[y * w as usize * 4..(y + 1) * w as usize * 4];
        for (s, d) in row.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let (r, g, b, a) = match px {
                Px::Argb => (s[2], s[1], s[0], s[3]),
                Px::Xrgb => (s[2], s[1], s[0], 255),
                Px::Abgr => (s[0], s[1], s[2], s[3]),
                Px::Xbgr => (s[0], s[1], s[2], 255),
            };
            // shm-форматы Wayland с альфой — premultiplied, как и у tiny-skia
            d.copy_from_slice(&[r, g, b, a]);
        }
    }
    Some(pm)
}

/// Сопоставление окон wlr-хендлов (app_id, title) с ext-хендлами (app_id, title).
/// Сначала точное совпадение пары, потом по app_id; один ext-хендл — одному окну.
pub fn match_ext(tops: &[(String, String)], ext: &[(String, String)]) -> Vec<Option<usize>> {
    let mut used = vec![false; ext.len()];
    let mut out = vec![None; tops.len()];
    for pass in 0..2 {
        for (i, (app, title)) in tops.iter().enumerate() {
            if out[i].is_some() {
                continue;
            }
            let hit = ext.iter().enumerate().position(|(j, (ea, et))| {
                !used[j] && ea == app && (pass == 1 || et == title)
            });
            if let Some(j) = hit {
                used[j] = true;
                out[i] = Some(j);
            }
        }
    }
    out
}

/// Какие карточки снимать: порядок показа, не больше MAX_THUMBS, скрытые (закрываемые) пропускаем.
pub fn capture_order(tops: &[Top]) -> Vec<u64> {
    crate::ui::tasks::order(tops).into_iter().take(MAX_THUMBS).map(|i| tops[i].id).collect()
}

/// Фейковая миниатюра для кадров и тестов: «окно приложения» с шапкой, строками и кнопкой.
pub fn fake(seed: u32, w: u32, h: u32) -> Pixmap {
    let mut pm = Pixmap::new(w, h).expect("pixmap");
    let hues: [[u8; 3]; 5] = [[0x3d, 0xae, 0xe9], [0x27, 0xae, 0x60], [0xf6, 0x74, 0x00], [0x9b, 0x59, 0xb6], [0xda, 0x44, 0x53]];
    let c = hues[seed as usize % hues.len()];
    pm.fill(tiny_skia::Color::from_rgba8(0xfc, 0xfc, 0xfc, 255));
    let mut p = tiny_skia::Paint::default();
    let mut rect = |pm: &mut Pixmap, x: f32, y: f32, rw: f32, rh: f32, col: [u8; 3], a: u8| {
        p.set_color_rgba8(col[0], col[1], col[2], a);
        if let Some(r) = tiny_skia::Rect::from_xywh(x, y, rw, rh) {
            pm.fill_rect(r, &p, tiny_skia::Transform::identity(), None);
        }
    };
    let (wf, hf) = (w as f32, h as f32);
    rect(&mut pm, 0.0, 0.0, wf, hf * 0.09, c, 255);
    let mut y = hf * 0.13;
    let mut n = 0;
    while y < hf * 0.8 {
        let lw = wf * (0.45 + 0.4 * (((n * 37 + seed * 11) % 10) as f32 / 10.0));
        rect(&mut pm, wf * 0.07, y, lw, hf * 0.018, [0x23, 0x26, 0x29], 150);
        if n % 4 == 3 {
            rect(&mut pm, wf * 0.07, y + hf * 0.03, wf * 0.86, hf * 0.09, c, 60);
            y += hf * 0.11;
        }
        y += hf * 0.04;
        n += 1;
    }
    rect(&mut pm, wf * 0.25, hf * 0.88, wf * 0.5, hf * 0.06, c, 255);
    pm
}

// ---------- Wayland-часть ----------

struct ExtTop {
    h: ExtForeignToplevelHandleV1,
    app_id: String,
    title: String,
    done: bool,
}

struct Job {
    top: u64,
    gen: u64,
    src: ExtImageCaptureSourceV1,
    session: ExtImageCopyCaptureSessionV1,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    size: (u32, u32),
    formats: Vec<wl_shm::Format>,
    pool: Option<SlotPool>,
    buf: Option<(Buffer, Px, u32)>,
}

impl Job {
    fn destroy(self) {
        if let Some(f) = &self.frame {
            f.destroy();
        }
        self.session.destroy();
        self.src.destroy();
    }
}

#[derive(Default)]
pub struct Capture {
    list: Option<ExtForeignToplevelListV1>,
    src_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    copy_mgr: Option<ExtImageCopyCaptureManagerV1>,
    ext: Vec<ExtTop>,
    new_ext: Vec<ExtTop>,
    queue: VecDeque<(u64, ExtForeignToplevelHandleV1)>,
    jobs: HashMap<u64, Job>,
    next_job: u64,
    gen: u64,
    target: (u32, u32),
    done: Vec<(u64, Pixmap)>,
}

impl Capture {
    pub fn new(
        list: Option<ExtForeignToplevelListV1>,
        src_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
        copy_mgr: Option<ExtImageCopyCaptureManagerV1>,
    ) -> Self {
        Capture { list, src_mgr, copy_mgr, ..Default::default() }
    }

    /// Композитор умеет снимать отдельное окно.
    pub fn available(&self) -> bool {
        self.list.is_some() && self.src_mgr.is_some() && self.copy_mgr.is_some()
    }

    /// Готовые снимки (id окна, уже в размере колодца).
    pub fn take_done(&mut self) -> Vec<(u64, Pixmap)> {
        std::mem::take(&mut self.done)
    }

    /// Начать снимать окна `want` = (id, app_id, title). Всё, что шло раньше, отменяется.
    pub fn begin(&mut self, qh: &QueueHandle<Wm>, want: &[(u64, String, String)], target: (u32, u32)) {
        self.cancel();
        if !self.available() {
            return;
        }
        self.target = target;
        let tops: Vec<(String, String)> = want.iter().map(|(_, a, t)| (a.clone(), t.clone())).collect();
        let ext: Vec<(String, String)> = self.ext.iter().map(|e| (e.app_id.clone(), e.title.clone())).collect();
        for (i, m) in match_ext(&tops, &ext).into_iter().enumerate() {
            if let Some(j) = m {
                self.queue.push_back((want[i].0, self.ext[j].h.clone()));
            }
        }
        self.pump(qh);
    }

    /// Экран задач закрыт или окна поменялись: оборвать копирования, отбросить очередь и ещё не забранные кадры.
    pub fn cancel(&mut self) {
        self.gen += 1;
        self.queue.clear();
        self.done.clear();
        for (_, j) in self.jobs.drain() {
            j.destroy();
        }
    }

    /// Идёт ли что-то (для отладки).
    pub fn busy(&self) -> bool {
        !self.jobs.is_empty() || !self.queue.is_empty()
    }

    fn pump(&mut self, qh: &QueueHandle<Wm>) {
        while self.jobs.len() < MAX_JOBS {
            let Some((top, h)) = self.queue.pop_front() else { return };
            let (Some(sm), Some(cm)) = (&self.src_mgr, &self.copy_mgr) else { return };
            let id = self.next_job;
            self.next_job += 1;
            let src = sm.create_source(&h, qh, ());
            let session = cm.create_session(&src, Options::empty(), qh, id);
            self.jobs.insert(
                id,
                Job { top, gen: self.gen, src, session, frame: None, size: (0, 0), formats: vec![], pool: None, buf: None },
            );
        }
    }

    fn drop_job(&mut self, id: u64, qh: &QueueHandle<Wm>) {
        if let Some(j) = self.jobs.remove(&id) {
            j.destroy();
        }
        self.pump(qh);
    }
}

fn ext_top<'a>(c: &'a mut Capture, h: &ExtForeignToplevelHandleV1) -> Option<(&'a mut ExtTop, bool)> {
    if let Some(i) = c.ext.iter().position(|e| &e.h == h) {
        return Some((&mut c.ext[i], false));
    }
    let i = c.new_ext.iter().position(|e| &e.h == h)?;
    Some((&mut c.new_ext[i], true))
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Wm {
    fn event(wm: &mut Self, _: &ExtForeignToplevelListV1, e: etl::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            etl::Event::Toplevel { toplevel } => {
                wm.cap.new_ext.push(ExtTop { h: toplevel, app_id: String::new(), title: String::new(), done: false });
            }
            etl::Event::Finished => {
                wm.cap.cancel();
                wm.cap.list = None;
                wm.cap.ext.clear();
            }
            _ => {}
        }
    }
    event_created_child!(Wm, ExtForeignToplevelListV1, [
        etl::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Wm {
    fn event(wm: &mut Self, h: &ExtForeignToplevelHandleV1, e: eth::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let c = &mut wm.cap;
        match e {
            eth::Event::Title { title } => {
                if let Some((t, _)) = ext_top(c, h) {
                    t.title = title;
                }
            }
            eth::Event::AppId { app_id } => {
                if let Some((t, _)) = ext_top(c, h) {
                    t.app_id = app_id;
                }
            }
            eth::Event::Done => {
                if let Some(i) = c.new_ext.iter().position(|e| &e.h == h) {
                    let mut t = c.new_ext.remove(i);
                    t.done = true;
                    c.ext.push(t);
                }
            }
            eth::Event::Closed => {
                c.new_ext.retain(|e| &e.h != h);
                c.ext.retain(|e| &e.h != h);
                c.queue.retain(|(_, q)| q != h);
                h.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for Wm {
    fn event(_: &mut Self, _: &ExtForeignToplevelImageCaptureSourceManagerV1, _: <ExtForeignToplevelImageCaptureSourceManagerV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ExtImageCaptureSourceV1, ()> for Wm {
    fn event(_: &mut Self, _: &ExtImageCaptureSourceV1, _: <ExtImageCaptureSourceV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for Wm {
    fn event(_: &mut Self, _: &ExtImageCopyCaptureManagerV1, _: <ExtImageCopyCaptureManagerV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u64> for Wm {
    fn event(wm: &mut Self, _: &ExtImageCopyCaptureSessionV1, e: ecs::Event, id: &u64, _: &Connection, qh: &QueueHandle<Self>) {
        let id = *id;
        match e {
            ecs::Event::BufferSize { width, height } => {
                if let Some(j) = wm.cap.jobs.get_mut(&id) {
                    j.size = (width, height);
                }
            }
            ecs::Event::ShmFormat { format } => {
                if let (Some(j), WEnum::Value(f)) = (wm.cap.jobs.get_mut(&id), format) {
                    j.formats.push(f);
                }
            }
            ecs::Event::Done => start_frame(wm, id, qh),
            ecs::Event::Stopped => wm.cap.drop_job(id, qh),
            _ => {}
        }
    }
}

/// Все ограничения буфера известны: заводим буфер и просим кадр.
fn start_frame(wm: &mut Wm, id: u64, qh: &QueueHandle<Wm>) {
    let ok = (|| {
        let j = wm.cap.jobs.get_mut(&id)?;
        if j.frame.is_some() || j.gen != wm.cap.gen {
            return None;
        }
        let (w, h) = j.size;
        if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
            return None;
        }
        let fmt = pick_format(&j.formats)?;
        let px = px_of(fmt)?;
        let stride = w * 4;
        let mut pool = SlotPool::new((stride * h) as usize, &wm.shm).ok()?;
        let (buf, _) = pool.create_buffer(w as i32, h as i32, stride as i32, fmt).ok()?;
        let frame = j.session.create_frame(qh, id);
        frame.attach_buffer(buf.wl_buffer());
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();
        j.frame = Some(frame);
        j.pool = Some(pool);
        j.buf = Some((buf, px, stride));
        Some(())
    })();
    if ok.is_none() {
        wm.cap.drop_job(id, qh);
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, u64> for Wm {
    fn event(wm: &mut Self, _: &ExtImageCopyCaptureFrameV1, e: ecf::Event, id: &u64, _: &Connection, qh: &QueueHandle<Self>) {
        let id = *id;
        match e {
            ecf::Event::Ready => {
                let target = wm.cap.target;
                let res = wm.cap.jobs.get_mut(&id).and_then(|j| {
                    let (buf, px, stride) = j.buf.as_ref()?;
                    let pool = j.pool.as_mut()?;
                    let data = buf.canvas(pool)?;
                    let src = to_pixmap(data, j.size.0, j.size.1, *stride as usize, *px)?;
                    let fit = fit_cover(&src, target.0, target.1)?;
                    Some((j.top, j.gen, fit))
                });
                if let Some((top, gen, fit)) = res {
                    if gen == wm.cap.gen {
                        wm.cap.done.push((top, fit));
                    }
                }
                wm.cap.drop_job(id, qh);
            }
            ecf::Event::Failed { .. } => wm.cap.drop_job(id, qh),
            _ => {}
        }
    }
}

// wl_buffer событий не требует (sctk сам обрабатывает release у своих буферов), но Dispatch нужен только если
// нет delegate_shm: он уже есть в main.rs.
#[allow(dead_code)]
fn _assert_buffer(_: &wl_buffer::WlBuffer) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(a: &str, t: &str) -> (String, String) {
        (a.into(), t.into())
    }

    #[test]
    fn match_exact_then_app_id() {
        let tops = vec![s("firefox", "A"), s("firefox", "B"), s("kalk", "Калькулятор")];
        let ext = vec![s("firefox", "B"), s("kalk", "Калькулятор (1)"), s("firefox", "A2")];
        let m = match_ext(&tops, &ext);
        // точные пары первыми: B -> 0; A не нашёл пару, берёт оставшийся firefox (2); kalk по app_id
        assert_eq!(m, vec![Some(2), Some(0), Some(1)]);
    }

    #[test]
    fn match_never_reuses_ext_handle() {
        let tops = vec![s("a", "x"), s("a", "y")];
        let ext = vec![s("a", "z")];
        let m = match_ext(&tops, &ext);
        assert_eq!(m.iter().flatten().count(), 1);
    }

    #[test]
    fn match_missing_is_none() {
        assert_eq!(match_ext(&[s("a", "x")], &[]), vec![None]);
    }

    #[test]
    fn pixmap_conversion_formats() {
        let buf = [10u8, 20, 30, 128, 1, 2, 3, 4];
        let a = to_pixmap(&buf, 2, 1, 8, Px::Argb).unwrap();
        let p = a.pixel(0, 0).unwrap();
        assert_eq!((p.red(), p.green(), p.blue()), (30, 20, 10));
        assert_eq!(p.alpha(), 128);
        let x = to_pixmap(&buf, 2, 1, 8, Px::Xrgb).unwrap();
        assert_eq!(x.pixel(1, 0).unwrap().alpha(), 255);
        let ab = to_pixmap(&buf, 2, 1, 8, Px::Abgr).unwrap();
        let q = ab.pixel(0, 0).unwrap();
        assert_eq!((q.red(), q.green(), q.blue()), (10, 20, 30));
    }

    #[test]
    fn pixmap_respects_stride_and_rejects_short_buffers() {
        let buf = vec![255u8; 3 * 16 + 8];
        assert!(to_pixmap(&buf, 2, 4, 16, Px::Xrgb).is_some());
        assert!(to_pixmap(&buf[..20], 2, 4, 16, Px::Xrgb).is_none());
        assert!(to_pixmap(&buf, 8, 1, 16, Px::Xrgb).is_none());
        assert!(to_pixmap(&buf, 0, 1, 16, Px::Xrgb).is_none());
    }

    #[test]
    fn format_preference() {
        use wl_shm::Format::*;
        assert_eq!(pick_format(&[Argb8888, Xrgb8888]), Some(Xrgb8888));
        assert_eq!(pick_format(&[Abgr8888]), Some(Abgr8888));
        assert_eq!(pick_format(&[Rgb565]), None);
        assert_eq!(pick_format(&[]), None);
    }

    #[test]
    fn cover_is_top_aligned() {
        // источник высокий: 4x16 -> 8x8; k=2, высота 32; верх сохранён, низ обрезан
        let mut src = Pixmap::new(4, 16).unwrap();
        src.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        let mut p = tiny_skia::Paint::default();
        p.set_color_rgba8(255, 0, 0, 255);
        src.fill_rect(tiny_skia::Rect::from_xywh(0.0, 0.0, 4.0, 2.0).unwrap(), &p, tiny_skia::Transform::identity(), None);
        let out = fit_cover(&src, 8, 8).unwrap();
        assert!(out.pixel(4, 1).unwrap().red() > 200, "верх красный");
        assert!(out.pixel(4, 7).unwrap().blue() > 200, "ниже синий");
    }

    #[test]
    fn fake_thumb_is_opaque_and_sized() {
        let pm = fake(1, 100, 200);
        assert_eq!((pm.width(), pm.height()), (100, 200));
        assert_eq!(pm.pixel(50, 100).unwrap().alpha(), 255);
    }

    #[test]
    fn capture_order_limits_and_skips_hidden() {
        let mut tops: Vec<Top> = (0..12).map(|i| Top { id: i + 1, seq: i, title: "t".into(), app_id: "a".into(), ..Default::default() }).collect();
        tops[11].hidden = true;
        let ids = capture_order(&tops);
        assert_eq!(ids.len(), MAX_THUMBS);
        assert!(!ids.contains(&12));
        assert_eq!(ids[0], 11); // свежее первым (seq больше)
    }
}
