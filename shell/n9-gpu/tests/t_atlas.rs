//! Атлас на llvmpipe: раскладка текста -> GL-загрузка -> Gpu::render -> сравнение с CPU-блитом тех же растров
//! (формула смешивания как в n9-gfx Canvas::glyph_run). Видеокарта ПК не используется (см. common::ctx).
mod common;
use n9_gpu::atlas::*;
use n9_gpu::glyph_raster::*;
use n9_gpu::icon_load::ThemeIcons;
use n9_gpu::text_layout::SubpixelMode;
use n9_gpu::*;
use std::cell::RefCell;
use std::rc::Rc;

const W: u32 = 320;
const H: u32 = 120;
const BG: Color = Color::hex(0x111318);
const FG: Color = Color::hex(0xe3e2e6);

fn div255(v: u32) -> u32 {
    (v + 128 + ((v + 128) >> 8)) >> 8
}

fn shared() -> Option<SharedAtlases> {
    let (reg, med) = load_noto_sans().ok()?;
    let r = TtfRaster::new(&[reg, med]).ok()?;
    Some(Rc::new(RefCell::new(Atlases::new(Box::new(r), Box::new(ThemeIcons::new())))))
}

/// CPU-эталон: растр глифа блитится в позицию PlacedGlyph с формулой n9-gfx.
fn cpu_blit(buf: &mut [u8], at: &mut Atlases, font: u8, s: &str, px: u32, x: f32, base: f32, color: Color) {
    let mut pen = x;
    for ch in s.chars() {
        let g = at.glyphs.rasterizer().rasterize(font, ch, px, 0);
        let gx = pen.round() as i32 + g.xmin;
        let gy = (base - (g.h as i32 + g.ymin) as f32).round() as i32;
        pen += g.advance;
        for yy in 0..g.h as i32 {
            for xx in 0..g.w as i32 {
                let (dx, dy) = (gx + xx, gy + yy);
                if dx < 0 || dy < 0 || dx >= W as i32 || dy >= H as i32 {
                    continue;
                }
                let cov = g.bmp[(yy as usize) * g.w + xx as usize] as u32;
                let a = if color.a == 255 { cov } else { div255(cov * color.a as u32) };
                let di = ((dy as u32 * W + dx as u32) * 4) as usize;
                let ia = 255 - a;
                buf[di] = (div255(color.r as u32 * a) + div255(buf[di] as u32 * ia)) as u8;
                buf[di + 1] = (div255(color.g as u32 * a) + div255(buf[di + 1] as u32 * ia)) as u8;
                buf[di + 2] = (div255(color.b as u32 * a) + div255(buf[di + 2] as u32 * ia)) as u8;
                buf[di + 3] = 255;
            }
        }
    }
}

fn bg_buf() -> Vec<u8> {
    let mut v = vec![0u8; (W * H * 4) as usize];
    for p in v.chunks_mut(4) {
        p.copy_from_slice(&[BG.r, BG.g, BG.b, 255]);
    }
    v
}

fn diff(a: &[u8], b: &[u8]) -> (u8, usize) {
    let mut mx = 0u8;
    let mut n = 0;
    for (x, y) in a.iter().zip(b) {
        let d = x.abs_diff(*y);
        mx = mx.max(d);
        if d > 3 {
            n += 1;
        }
    }
    (mx, n)
}

#[test]
fn text_matches_cpu_and_survives_frames() {
    let Some(at) = shared() else { return eprintln!("нет NotoSans -- пропуск") };
    let tc = common::ctx();
    let mut gpu = Gpu::new(tc.gl.clone()).unwrap();
    gpu.set_texture_source(Box::new(at.clone()));
    let t = common::fbo(&tc.gl, W, H);
    let text = "Привет, мир! Wi-Fi 123 gjpq";
    for frame in 0..3 {
        let mut cmds = vec![Cmd::Clear(BG)];
        let (c, w) = at.borrow_mut().text_cmds(0, text, 22, 10.3, 40.0, FG, SubpixelMode::Snap);
        assert!(w > 100.0);
        cmds.extend(c);
        let (c, _) = at.borrow_mut().text_cmds(1, "Medium Жук", 33, 12.0, 100.0, FG, SubpixelMode::Snap);
        cmds.extend(c);
        gpu.render(&t, &cmds, &[]);
        let got = gpu.read_pixels(&t);
        let mut want = bg_buf();
        {
            let mut a = at.borrow_mut();
            cpu_blit(&mut want, &mut a, 0, text, 22, 10.3, 40.0, FG);
            cpu_blit(&mut want, &mut a, 1, "Medium Жук", 33, 12.0, 100.0, FG);
        }
        let (mx, n) = diff(&got, &want);
        eprintln!("кадр {frame}: max diff {mx}, пикселей >3: {n}, глифов в атласе {}", at.borrow().glyphs.len());
        assert!(mx <= 3 || n == 0, "GPU-текст расходится с CPU: max {mx}, n {n}");
        let ink = got.chunks(4).filter(|p| p[0] > 100).count();
        assert!(ink > 200, "текст не нарисован");
        if frame == 0 {
            assert!(at.borrow().glyphs.stats.misses > 10);
        }
    }
    // 2-й и 3-й кадры: только попадания
    let st = at.borrow().glyphs.stats;
    assert!(st.hits >= 2 * 30, "кэш не работает: {st:?}");
}

#[test]
fn quarter_subpixel_renders_distinct_variants() {
    let Some(at) = shared() else { return };
    let tc = common::ctx();
    let mut gpu = Gpu::new(tc.gl.clone()).unwrap();
    gpu.set_texture_source(Box::new(at.clone()));
    let t = common::fbo(&tc.gl, W, H);
    let mut renders = Vec::new();
    for sub in 0..4 {
        let (c, _) = at.borrow_mut().text_cmds(0, "lill", 30, 10.0 + sub as f32 * 0.25, 60.0, FG, SubpixelMode::Quarter);
        let mut cmds = vec![Cmd::Clear(BG)];
        cmds.extend(c);
        gpu.render(&t, &cmds, &[]);
        renders.push(gpu.read_pixels(&t));
    }
    for i in 1..4 {
        assert_ne!(renders[i], renders[i - 1], "sub {i} не отличается");
    }
    // Snap и Quarter для одного глифа в целой позиции совпадают
    let mut got = Vec::new();
    for mode in [SubpixelMode::Snap, SubpixelMode::Quarter] {
        let (c, _) = at.borrow_mut().text_cmds(0, "l", 30, 10.0, 60.0, FG, mode);
        let mut cmds = vec![Cmd::Clear(BG)];
        cmds.extend(c);
        gpu.render(&t, &cmds, &[]);
        got.push(gpu.read_pixels(&t));
    }
    assert!(got[0] == got[1], "Snap != Quarter при целой позиции");
}

#[test]
fn page_eviction_keeps_rendering_correct() {
    let Some(at) = shared() else { return };
    let tc = common::ctx();
    let mut gpu = Gpu::new(tc.gl.clone()).unwrap();
    gpu.set_texture_source(Box::new(at.clone()));
    let t = common::fbo(&tc.gl, W, H);
    // много больших кеглей подряд по кадрам: страницы заполняются, вытесняются, текст остаётся верным
    for (i, px) in (100..520).step_by(10).enumerate() {
        let mut cmds = vec![Cmd::Clear(BG)];
        let (c, _) = at.borrow_mut().text_cmds(0, "АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩ", px, 0.0, 100.0, FG, SubpixelMode::Snap);
        cmds.extend(c);
        gpu.render(&t, &cmds, &[]);
        let mut want = bg_buf();
        cpu_blit(&mut want, &mut at.borrow_mut(), 0, "АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩ", px, 0.0, 100.0, FG);
        let (mx, n) = diff(&gpu.read_pixels(&t), &want);
        assert!(mx <= 3 || n == 0, "кадр {i} px {px}: max {mx} n {n}");
        assert!(at.borrow().gpu_bytes() <= 16 << 20);
    }
    let st = at.borrow().glyphs.stats;
    eprintln!("вытеснений страниц: {}, неудач: {}", st.page_evictions, st.failures);
    assert!(st.page_evictions > 0, "вытеснение не проверено");
}

#[test]
fn svg_icon_via_resvg_renders() {
    let Some(at) = shared() else { return };
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><rect x="4" y="4" width="40" height="40" rx="10" fill="#ff0000"/></svg>"##;
    let dir = std::env::temp_dir().join("n9gpu-t-icon");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("red.svg");
    std::fs::write(&path, svg).unwrap();
    let tc = common::ctx();
    let mut gpu = Gpu::new(tc.gl.clone()).unwrap();
    gpu.set_texture_source(Box::new(at.clone()));
    let t = common::fbo(&tc.gl, W, H);
    let cmd = at.borrow_mut().app_icon_cmd(path.to_str().unwrap(), 20, 10, 64, 1.0).expect("иконка");
    assert!(at.borrow_mut().app_icon_cmd("/нет/такой.svg", 0, 0, 64, 1.0).is_none());
    gpu.render(&t, &[Cmd::Clear(BG), cmd], &[]);
    let px = gpu.read_pixels(&t);
    let at_ = |x: u32, y: u32| &px[((y * W + x) * 4) as usize..][..4];
    assert_eq!(at_(52, 42), &[255, 0, 0, 255], "центр иконки");
    assert_eq!(at_(5, 5), &[BG.r, BG.g, BG.b, 255], "вне иконки фон");
}

// --- прогрев без GL: заглушка TexBackend ---

struct FakeRaster;
impl GlyphRasterizer for FakeRaster {
    fn rasterize(&mut self, _f: u8, c: char, px: u32, sub: u8) -> RasterGlyph {
        if c == ' ' {
            return RasterGlyph { advance: 4.0, ..Default::default() };
        }
        let (w, h) = (px as usize, px as usize);
        RasterGlyph { w, h, xmin: 0, ymin: 0, advance: px as f32, bmp: vec![c as u8 | sub; w * h] }
    }
    fn advance(&mut self, _f: u8, c: char, px: u32) -> f32 {
        if c == ' ' { 4.0 } else { px as f32 }
    }
    fn ascent(&self, _f: u8, px: u32) -> f32 { px as f32 }
    fn descent(&self, _f: u8, _px: u32) -> f32 { 0.0 }
}

struct CntIcons {
    n: Rc<std::cell::Cell<u32>>,
}
impl IconSource for CntIcons {
    fn load(&mut self, name: &str, px: u32) -> Option<IconImage> {
        self.n.set(self.n.get() + 1);
        if name == "none" {
            return None;
        }
        Some(IconImage { w: px, h: px, rgba: vec![3; (px * px * 4) as usize] })
    }
}

#[derive(Default)]
struct Mirror {
    tex: std::collections::HashMap<u32, Vec<u8>>,
    uploads: usize,
}
impl TexBackend for Mirror {
    fn create(&mut self, id: TexId, w: u32, h: u32, fmt: TexFormat) {
        let bpp = if fmt == TexFormat::R8 { 1 } else { 4 };
        self.tex.insert(id.0, vec![0; (w * h) as usize * bpp]);
    }
    fn upload(&mut self, id: TexId, x: u32, y: u32, w: u32, h: u32, data: &[u8]) {
        self.uploads += 1;
        let t = self.tex.get_mut(&id.0).expect("загрузка без текстуры");
        let bpp = data.len() / (w * h) as usize;
        let stride = GLYPH_PAGE as usize; // глифы; для иконок ниже не читаем пиксель
        let _ = (x, y, h, bpp, stride, t);
    }
    fn delete(&mut self, id: TexId) {
        self.tex.remove(&id.0);
    }
}

#[test]
fn warmup_glyph_is_pending_then_in_atlas_without_gl() {
    let mut a = Atlases::new(Box::new(FakeRaster), Box::new(ThemeIcons::new()));
    assert!(a.ready());
    assert!(!a.pending_uploads());
    a.warmup_glyphs(0, 16, "A");
    assert!(a.pending_uploads(), "растр в очереди до кадра");
    assert!(a.glyphs.len() >= 1);
    assert!(a.ready());
    let mut m = Mirror::default();
    a.flush_to(&mut m);
    assert!(!a.pending_uploads());
    assert_eq!(m.uploads, 1);
    assert!(a.glyphs.get(&mut a.queue, GlyphKey { font: 0, ch: 'A', px: 16, sub: 0 }).is_some());
    assert!(!a.pending_uploads(), "повтор не ставит загрузку");
}

#[test]
fn warmup_page_survives_next_frame_and_hole_clears() {
    let mut a = Atlases::new(Box::new(FakeRaster), Box::new(ThemeIcons::new()));
    a.glyphs = GlyphAtlas::new(Box::new(FakeRaster), 2);
    let key = |i: u32| GlyphKey { font: 0, ch: char::from_u32(0x400 + i).unwrap(), px: 255, sub: 0 };
    for i in 0..64 {
        assert!(a.glyphs.get(&mut a.queue, key(i)).is_some());
    }
    a.warmup_glyphs(0, 16, "A");
    let mut i = 64u32;
    loop {
        if a.glyphs.get(&mut a.queue, key(i)).is_none() {
            break;
        }
        i += 1;
        assert!(i < 300, "страницы не заполнились");
    }
    assert!(!a.ready(), "глиф запрошен, места нет");
    let failed = i;
    a.next_frame();
    assert!(a.glyphs.get(&mut a.queue, key(failed)).is_some());
    assert!(a.ready());
    let misses = a.glyphs.stats.misses;
    assert!(a.glyphs.get(&mut a.queue, GlyphKey { font: 0, ch: 'A', px: 16, sub: 0 }).is_some());
    assert_eq!(a.glyphs.stats.misses, misses, "прогретый глиф не вытеснен в этом кадре");
}

#[test]
fn icon_warmup_budget_negative_and_not_a_glyph_hole() {
    let n = Rc::new(std::cell::Cell::new(0u32));
    let mut a = Atlases::new(Box::new(FakeRaster), Box::new(CntIcons { n: n.clone() }));
    let names = vec!["a".into(), "b".into(), "none".into(), "c".into()];
    assert_eq!(a.warmup_icons(&names, 8, 1), 3);
    assert_eq!(n.get(), 1);
    assert_eq!(a.warmup_icons(&names, 8, 10), 0);
    assert_eq!(n.get(), 4, "повторно холодные не грузятся");
    assert!(a.app_icon("none", 8).is_none());
    assert_eq!(n.get(), 4, "отсутствие запомнено");
    assert!(a.ready());

    let n2 = Rc::new(std::cell::Cell::new(0u32));
    let mut b = Atlases::new(Box::new(FakeRaster), Box::new(CntIcons { n: n2 }));
    b.icons = IconAtlas::new(Box::new(CntIcons { n: Rc::new(std::cell::Cell::new(0)) }), 400_000);
    let big = vec!["a".into(), "b".into()];
    assert_eq!(b.warmup_icons(&big, 300, 10), 0);
    assert_eq!(b.icons.len(), 1);
    assert!(b.icons.gpu_bytes() <= 400_000);
    assert_eq!(b.warmup_icons(&big, 300, 10), 0);
    assert_eq!(b.icons.len(), 1, "на потолке байт не копим");
    assert!(b.ready(), "иконки не делают ready ложным");
}

#[test]
fn warmed_icon_not_evicted_on_the_following_frame() {
    let mut a = Atlases::new(Box::new(FakeRaster), Box::new(CntIcons { n: Rc::new(std::cell::Cell::new(0)) }));
    a.icons = IconAtlas::new(Box::new(CntIcons { n: Rc::new(std::cell::Cell::new(0)) }), 800_000);
    let rgba = vec![9u8; 300 * 300 * 4];
    assert!(a.warmup_icon_rgba("keep", 300, &rgba, 300, 300).is_some());
    assert!(a.pending_uploads());
    a.next_frame();
    assert!(a.app_icon("b", 300).is_some());
    assert!(a.app_icon("c", 300).is_none(), "в этом кадре вытеснять прогретое нельзя");
    let misses = a.icons.stats.misses;
    assert!(a.app_icon("keep", 300).is_some());
    assert_eq!(a.icons.stats.misses, misses);
}

#[test]
fn ui_px_rounds_shell_scale() {
    assert_eq!(ui_px(12, 2.75), 33);
    assert_eq!(ui_px(13, 2.75), 36);
    assert_eq!(ui_px(14, 2.75), 39);
    assert_eq!(ui_px(15, 2.75), 41);
    assert_eq!(ui_px(16, 2.75), 44);
    assert_eq!(ui_px(26, 2.75), 72);
    assert_eq!(ui_px(28, 2.75), 77);
    let s = ui_charset();
    assert!(s.contains('A') && s.contains('я') && s.contains('Ё') && s.contains('ё') && s.contains('5'));
}

#[test]
fn theme_icons_preload_remembers_miss_and_budget() {
    let dir = std::env::temp_dir().join(format!("n9-themeicons-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let body = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#f00"/></svg>"##;
    let mut paths = Vec::new();
    for name in ["t1.svg", "t2.svg", "t3.svg"] {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        paths.push(p.to_string_lossy().into_owned());
    }
    let mut t = ThemeIcons::new();
    t.dirs.clear();
    assert_eq!(t.preload_some(&paths, 16, 1), 2);
    std::fs::remove_file(&paths[0]).unwrap();
    assert!(IconSource::load(&mut t, &paths[0], 16).is_some(), "второй раз не с диска");
    let miss = dir.join("nope.svg").to_string_lossy().into_owned();
    assert_eq!(t.preload_some(&[miss.clone()], 16, 2), 0);
    std::fs::write(&miss, body).unwrap();
    assert!(IconSource::load(&mut t, &miss, 16).is_none());
    let _ = std::fs::remove_file(&miss);
}
