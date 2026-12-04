//! Сравнение GPU-пути (n9-gpu, llvmpipe) с эталоном CPU (tiny-skia, те же вызовы, что в n9-gfx Canvas).
mod common;
use n9_gpu::*;
use tiny_skia::{FillRule, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

const KAPPA: f32 = 0.552_284_75;
const W: u32 = 360;
const H: u32 = 640;

fn sk(c: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a)
}
fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(sk(c));
    p.anti_alias = true;
    p
}
fn rrect_path(x: f32, y: f32, w: f32, h: f32, rad: [f32; 4]) -> tiny_skia::Path {
    let m = w.min(h) / 2.0;
    let [tl, tr, br, bl] = rad.map(|v| v.clamp(0.0, m));
    let mut pb = PathBuilder::new();
    pb.move_to(x + tl, y);
    pb.line_to(x + w - tr, y);
    pb.cubic_to(x + w - tr + tr * KAPPA, y, x + w, y + tr - tr * KAPPA, x + w, y + tr);
    pb.line_to(x + w, y + h - br);
    pb.cubic_to(x + w, y + h - br + br * KAPPA, x + w - br + br * KAPPA, y + h, x + w - br, y + h);
    pb.line_to(x + bl, y + h);
    pb.cubic_to(x + bl - bl * KAPPA, y + h, x, y + h - bl + bl * KAPPA, x, y + h - bl);
    pb.line_to(x, y + tl);
    pb.cubic_to(x, y + tl - tl * KAPPA, x + tl - tl * KAPPA, y, x + tl, y);
    pb.close();
    pb.finish().unwrap()
}

/// Эталонный холст CPU.
struct Ref {
    pm: Pixmap,
    clips: Vec<(i32, i32, i32, i32)>,
}
impl Ref {
    fn new() -> Ref {
        Ref { pm: Pixmap::new(W, H).unwrap(), clips: vec![] }
    }
    fn mask(&self) -> Option<Mask> {
        let c = self.clips.last()?;
        let mut m = Mask::new(W, H).unwrap();
        let mut pb = PathBuilder::new();
        pb.push_rect(tiny_skia::Rect::from_ltrb(c.0 as f32, c.1 as f32, c.2 as f32, c.3 as f32).unwrap());
        m.fill_path(&pb.finish().unwrap(), FillRule::Winding, false, Transform::identity());
        Some(m)
    }
    fn exec(&mut self, c: &Cmd) {
        let mask = self.mask();
        match c {
            Cmd::Clear(col) => self.pm.fill(sk(*col)),
            Cmd::Rect { r, color } => {
                let mut p = paint(*color);
                p.anti_alias = false;
                self.pm.fill_rect(tiny_skia::Rect::from_xywh(r.x, r.y, r.w, r.h).unwrap(), &p, Transform::identity(), mask.as_ref());
            }
            Cmd::RRect { r, rad, fill, stroke } => {
                if fill.a > 0 {
                    self.pm.fill_path(&rrect_path(r.x, r.y, r.w, r.h, *rad), &paint(*fill), FillRule::Winding, Transform::identity(), mask.as_ref());
                }
                if let Some((sw, sc)) = stroke {
                    let h = sw / 2.0;
                    let p = rrect_path(r.x + h, r.y + h, r.w - 2.0 * h, r.h - 2.0 * h, rad.map(|v| (v - h).max(0.0)));
                    let st = Stroke { width: *sw, ..Default::default() };
                    self.pm.stroke_path(&p, &paint(*sc), &st, Transform::identity(), mask.as_ref());
                }
            }
            Cmd::Circle { cx, cy, r, color } => {
                let p = PathBuilder::from_circle(*cx, *cy, *r).unwrap();
                self.pm.fill_path(&p, &paint(*color), FillRule::Winding, Transform::identity(), mask.as_ref());
            }
            Cmd::Line { x0, y0, x1, y1, width, color } => {
                let mut pb = PathBuilder::new();
                pb.move_to(*x0, *y0);
                pb.line_to(*x1, *y1);
                let st = Stroke { width: *width, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
                self.pm.stroke_path(&pb.finish().unwrap(), &paint(*color), &st, Transform::identity(), mask.as_ref());
            }
            Cmd::Shadow { r, rad, blur, dy, alpha } => {
                let blur = *blur as i32;
                let pad = blur * 2;
                let (w, h) = (r.w.round() as i32, r.h.round() as i32);
                let img = make_shadow(w, h, *rad, blur, pad);
                let (px, py) = (r.x.round() as i32 - pad, (r.y + dy).round() as i32 - pad);
                let pp = PixmapPaint { opacity: *alpha, ..Default::default() };
                self.pm.draw_pixmap(px, py, img.as_ref(), &pp, Transform::identity(), mask.as_ref());
            }
            Cmd::Glyphs { quads, color, .. } => {
                for q in quads {
                    // тестовый глиф: R8 из glyph_data()
                    let (gw, gh, d) = glyph_data();
                    let (gx, gy) = (q.dst.x as i32, q.dst.y as i32);
                    let clip = self.clips.last().copied().unwrap_or((0, 0, W as i32, H as i32));
                    for yy in 0..gh {
                        for xx in 0..gw {
                            let (x, y) = (gx + xx, gy + yy);
                            if x < clip.0 || x >= clip.2 || y < clip.1 || y >= clip.3 {
                                continue;
                            }
                            let cov = d[(yy * gw + xx) as usize] as f32 / 255.0 * color.a as f32 / 255.0;
                            let i = ((y as u32 * W + x as u32) * 4) as usize;
                            let px = self.pm.data_mut();
                            for (k, v) in [color.r, color.g, color.b].iter().enumerate() {
                                px[i + k] = (*v as f32 * cov + px[i + k] as f32 * (1.0 - cov)).round() as u8;
                            }
                            px[i + 3] = (255.0 * cov + px[i + 3] as f32 * (1.0 - cov)).round() as u8;
                        }
                    }
                }
            }
            Cmd::Image { dst, alpha, .. } => {
                let img = icon_pixmap();
                let pp = PixmapPaint { opacity: *alpha, ..Default::default() };
                self.pm.draw_pixmap(dst.x as i32, dst.y as i32, img.as_ref(), &pp, Transform::identity(), mask.as_ref());
            }
            Cmd::PushClip(r) => {
                let p = self.clips.last().copied().unwrap_or((0, 0, W as i32, H as i32));
                self.clips.push((r.x.max(p.0), r.y.max(p.1), r.right().min(p.2), r.bottom().min(p.3)));
            }
            Cmd::PopClip => {
                self.clips.pop();
            }
        }
    }
}

fn make_shadow(w: i32, h: i32, rad: f32, blur: i32, pad: i32) -> Pixmap {
    let (pw, ph) = ((w + 2 * pad) as u32, (h + 2 * pad) as u32);
    let mut pm = Pixmap::new(pw, ph).unwrap();
    let p = rrect_path(pad as f32, pad as f32, w as f32, h as f32, [rad; 4]);
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
    let (pw, ph) = (pw as usize, ph as usize);
    let mut a: Vec<f32> = pm.data().chunks_exact(4).map(|p| p[3] as f32).collect();
    let r = (blur / 2).max(1) as usize;
    for _ in 0..3 {
        a = box_blur(&a, pw, ph, r, true);
        a = box_blur(&a, pw, ph, r, false);
    }
    for (p, v) in pm.data_mut().chunks_exact_mut(4).zip(a) {
        p[3] = v.round() as u8;
    }
    pm
}
fn box_blur(src: &[f32], w: usize, h: usize, r: usize, horiz: bool) -> Vec<f32> {
    let mut out = vec![0.0; src.len()];
    let d = (2 * r + 1) as f32;
    let (n, m) = if horiz { (h, w) } else { (w, h) };
    for i in 0..n {
        for j in 0..m as isize {
            let mut s = 0.0;
            for k in -(r as isize)..=(r as isize) {
                let t = j + k;
                if t >= 0 && t < m as isize {
                    let idx = if horiz { i * w + t as usize } else { t as usize * w + i };
                    s += src[idx];
                }
            }
            let idx = if horiz { i * w + j as usize } else { j as usize * w + i };
            out[idx] = s / d;
        }
    }
    out
}

fn glyph_data() -> (i32, i32, Vec<u8>) {
    let (w, h) = (14, 18);
    let mut d = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - 6.5;
            let dy = y as f32 - 8.5;
            let r = (dx * dx / 30.0 + dy * dy / 70.0).sqrt();
            d[(y * w + x) as usize] = ((1.0 - r).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    (w, h, d)
}
fn icon_pixmap() -> Pixmap {
    let mut pm = Pixmap::new(32, 32).unwrap();
    let mut p = Paint::default();
    p.set_color_rgba8(240, 80, 60, 255);
    p.anti_alias = true;
    pm.fill_path(&PathBuilder::from_circle(16.0, 16.0, 13.0).unwrap(), &p, FillRule::Winding, Transform::identity(), None);
    p.set_color_rgba8(30, 160, 255, 200);
    pm.fill_rect(tiny_skia::Rect::from_xywh(8.0, 14.0, 16.0, 4.0).unwrap(), &p, Transform::identity(), None);
    pm
}

struct Metrics {
    mean: f64,
    max: u8,
    frac_big: f64,
}
/// Сравнение premult RGBA (оба буфера premult). big = доля каналов с отличием > 32.
fn compare(a: &[u8], b: &[u8]) -> Metrics {
    let mut sum = 0u64;
    let mut max = 0u8;
    let mut big = 0u64;
    for (x, y) in a.iter().zip(b) {
        let d = x.abs_diff(*y);
        sum += d as u64;
        max = max.max(d);
        if d > 32 {
            big += 1;
        }
    }
    Metrics { mean: sum as f64 / a.len() as f64, max, frac_big: big as f64 / a.len() as f64 }
}

fn save(name: &str, data: &[u8]) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("shots");
    std::fs::create_dir_all(&dir).unwrap();
    let mut pm = Pixmap::new(W, H).unwrap();
    pm.data_mut().copy_from_slice(data);
    pm.save_png(dir.join(name)).unwrap();
}

fn setup() -> (common::TestCtx, Gpu, Target) {
    let c = common::ctx();
    let mut gpu = Gpu::new(c.gl.clone()).expect("Gpu::new");
    let mut tx = textures::SimpleTextures::new();
    let (gw, gh, gd) = glyph_data();
    tx.upload(&c.gl, TexKey(1), TexFormat::R8, gw as u32, gh as u32, &gd).unwrap();
    let ic = icon_pixmap();
    tx.upload(&c.gl, TexKey(2), TexFormat::Rgba8Premul, 32, 32, ic.data()).unwrap();
    gpu.set_texture_source(Box::new(tx));
    let t = common::fbo(&c.gl, W, H);
    (c, gpu, t)
}

fn run(name: &str, cmds: Vec<Cmd>, mean_max: f64, big_max: f64) {
    let (_c, mut gpu, t) = setup();
    gpu.render(&t, &cmds, &[]);
    let g = gpu.read_pixels(&t);
    let mut r = Ref::new();
    for c in &cmds {
        r.exec(c);
    }
    let m = compare(&g, r.pm.data());
    save(&format!("{name}-gpu.png"), &g);
    save(&format!("{name}-cpu.png"), r.pm.data());
    eprintln!("{name}: mean={:.4} max={} big={:.5}% calls={} quads={}", m.mean, m.max, m.frac_big * 100.0, gpu.stats().draw_calls, gpu.stats().quads);
    assert!(m.mean < mean_max, "{name}: средняя ошибка {} >= {}", m.mean, mean_max);
    assert!(m.frac_big < big_max, "{name}: доля больших отличий {} >= {}", m.frac_big, big_max);
}

const BG: Color = Color::hex(0x111318);

#[test]
fn rect_exact() {
    run("rect", vec![Cmd::Clear(BG), Cmd::Rect { r: Rect::new(10.0, 10.0, 100.0, 50.0), color: Color::hex(0xa8c7fa) }, Cmd::Rect { r: Rect::new(50.0, 30.0, 100.0, 50.0), color: Color::rgba(255, 0, 0, 128) }], 0.05, 0.0001);
}

#[test]
fn rrect_fill_corners() {
    run(
        "rrect",
        vec![
            Cmd::Clear(BG),
            Cmd::RRect { r: Rect::new(10.0, 10.0, 160.0, 80.0), rad: [20.0; 4], fill: Color::hex(0x2b2d31), stroke: None },
            Cmd::RRect { r: Rect::new(190.0, 10.0, 150.0, 80.0), rad: [30.0, 4.0, 30.0, 4.0], fill: Color::hex(0xa8c7fa), stroke: None },
            Cmd::RRect { r: Rect::new(10.0, 110.0, 200.0, 56.0), rad: [28.0; 4], fill: Color::hex(0xffb4ab), stroke: None },
            Cmd::RRect { r: Rect::new(20.5, 190.3, 120.7, 60.2), rad: [16.0, 16.0, 0.0, 0.0], fill: Color::rgba(100, 200, 100, 180), stroke: None },
            Cmd::RRect { r: Rect::new(200.0, 190.0, 40.0, 40.0), rad: [100.0; 4], fill: Color::hex(0xe3e2e6), stroke: None },
        ],
        0.25,
        0.003,
    );
}

#[test]
fn rrect_stroke() {
    run(
        "stroke",
        vec![
            Cmd::Clear(BG),
            Cmd::RRect { r: Rect::new(10.0, 10.0, 160.0, 80.0), rad: [24.0; 4], fill: Color::TRANSPARENT, stroke: Some((3.0, Color::hex(0xc4c6d0))) },
            Cmd::RRect { r: Rect::new(190.0, 10.0, 150.0, 80.0), rad: [24.0; 4], fill: Color::hex(0x2b2d31), stroke: Some((2.0, Color::hex(0xa8c7fa))) },
        ],
        0.3,
        0.004,
    );
}

#[test]
fn circle_line() {
    run(
        "circle_line",
        vec![
            Cmd::Clear(BG),
            Cmd::Circle { cx: 80.0, cy: 80.0, r: 40.0, color: Color::hex(0xa8c7fa) },
            Cmd::Circle { cx: 200.3, cy: 70.6, r: 6.5, color: Color::rgba(255, 180, 171, 200) },
            Cmd::Line { x0: 20.0, y0: 150.0, x1: 300.0, y1: 220.0, width: 6.0, color: Color::hex(0xe3e2e6) },
            Cmd::Line { x0: 40.0, y0: 260.0, x1: 40.0, y1: 260.0, width: 12.0, color: Color::hex(0xffb4ab) },
            Cmd::Line { x0: 100.0, y0: 300.0, x1: 200.0, y1: 300.0, width: 2.0, color: Color::hex(0xffffff) },
        ],
        0.25,
        0.003,
    );
}

#[test]
fn shadow_close() {
    run(
        "shadow",
        vec![
            Cmd::Clear(Color::hex(0xdddddd)),
            Cmd::shadow_dp(Rect::new(40.0, 60.0, 260.0, 120.0), 24.0, 6.0, 1.0),
            Cmd::RRect { r: Rect::new(40.0, 60.0, 260.0, 120.0), rad: [24.0; 4], fill: Color::hex(0xffffff), stroke: None },
            Cmd::shadow_dp(Rect::new(40.0, 260.0, 60.0, 60.0), 30.0, 3.0, 2.75),
            Cmd::RRect { r: Rect::new(40.0, 260.0, 60.0, 60.0), rad: [30.0; 4], fill: Color::hex(0xffffff), stroke: None },
        ],
        1.2,
        0.02,
    );
}

#[test]
fn clip_scissor() {
    run(
        "clip",
        vec![
            Cmd::Clear(BG),
            Cmd::PushClip(RectPx::new(30, 30, 200, 100)),
            Cmd::RRect { r: Rect::new(10.0, 10.0, 300.0, 200.0), rad: [30.0; 4], fill: Color::hex(0xa8c7fa), stroke: None },
            Cmd::PushClip(RectPx::new(100, 60, 300, 40)),
            Cmd::Circle { cx: 150.0, cy: 80.0, r: 60.0, color: Color::hex(0xffb4ab) },
            Cmd::PopClip,
            Cmd::Rect { r: Rect::new(0.0, 100.0, 360.0, 4.0), color: Color::WHITE },
            Cmd::PopClip,
            Cmd::Rect { r: Rect::new(0.0, 300.0, 30.0, 30.0), color: Color::hex(0x00ff00) },
        ],
        0.25,
        0.003,
    );
}

#[test]
fn textures_and_batching() {
    let glyphs: Vec<TexQuad> = (0..10).map(|i| TexQuad { dst: Rect::new(20.0 + i as f32 * 15.0, 50.0, 14.0, 18.0), uv: [0.0, 0.0, 1.0, 1.0] }).collect();
    let cmds = vec![
        Cmd::Clear(BG),
        Cmd::RRect { r: Rect::new(10.0, 40.0, 200.0, 40.0), rad: [8.0; 4], fill: Color::hex(0x2b2d31), stroke: None },
        Cmd::Glyphs { tex: TexKey(1), quads: glyphs.clone(), color: Color::hex(0xe3e2e6) },
        Cmd::Image { tex: TexKey(2), dst: Rect::new(20.0, 100.0, 32.0, 32.0), uv: [0.0, 0.0, 1.0, 1.0], alpha: 1.0, tint: Color::WHITE },
        Cmd::Image { tex: TexKey(2), dst: Rect::new(70.0, 100.0, 32.0, 32.0), uv: [0.0, 0.0, 1.0, 1.0], alpha: 0.5, tint: Color::WHITE },
        Cmd::Glyphs { tex: TexKey(1), quads: glyphs[..4].iter().map(|q| TexQuad { dst: Rect::new(q.dst.x, 160.0, 14.0, 18.0), ..*q }).collect(), color: Color::rgba(168, 199, 250, 128) },
        Cmd::PushClip(RectPx::new(0, 200, 60, 40)),
        Cmd::Glyphs { tex: TexKey(1), quads: vec![TexQuad { dst: Rect::new(50.0, 210.0, 14.0, 18.0), uv: [0.0, 0.0, 1.0, 1.0] }], color: Color::WHITE },
        Cmd::PopClip,
    ];
    run("tex", cmds, 0.1, 0.002);
}

#[test]
fn flush_on_texture_change_only() {
    let (_c, mut gpu, t) = setup();
    let q = |x| TexQuad { dst: Rect::new(x, 10.0, 14.0, 18.0), uv: [0.0, 0.0, 1.0, 1.0] };
    // 100 фигур + глифы + фигуры + глифы: draw call-ов должно быть 1 (фигуры/глифы tex1) + 1 (смена на tex2) = 2
    let mut cmds = vec![Cmd::Clear(BG)];
    for i in 0..100 {
        cmds.push(Cmd::RRect { r: Rect::new((i % 10) as f32 * 30.0, (i / 10) as f32 * 30.0 + 40.0, 28.0, 28.0), rad: [8.0; 4], fill: Color::hex(0x2b2d31), stroke: None });
    }
    cmds.push(Cmd::Glyphs { tex: TexKey(1), quads: vec![q(10.0), q(30.0)], color: Color::WHITE });
    cmds.push(Cmd::Circle { cx: 50.0, cy: 400.0, r: 10.0, color: Color::WHITE });
    cmds.push(Cmd::Glyphs { tex: TexKey(1), quads: vec![q(50.0)], color: Color::WHITE });
    cmds.push(Cmd::Image { tex: TexKey(2), dst: Rect::new(10.0, 500.0, 32.0, 32.0), uv: [0.0, 0.0, 1.0, 1.0], alpha: 1.0, tint: Color::WHITE });
    gpu.render(&t, &cmds, &[]);
    let s = gpu.stats();
    eprintln!("stats {:?}", s);
    assert_eq!(s.draw_calls, 2);
    assert_eq!(s.quads, 100 + 2 + 1 + 1 + 1);
    // клип-отсечение
    let cmds = vec![Cmd::PushClip(RectPx::new(0, 0, 10, 10)), Cmd::Circle { cx: 200.0, cy: 200.0, r: 5.0, color: Color::WHITE }, Cmd::PopClip];
    gpu.render(&t, &cmds, &[]);
    assert_eq!(gpu.stats().quads, 0);
    assert_eq!(gpu.stats().cmds_culled, 1);
}

#[test]
fn damage_limits_writes() {
    let (_c, mut gpu, t) = setup();
    gpu.render(&t, &[Cmd::Clear(Color::hex(0xff0000))], &[]);
    gpu.render(&t, &[Cmd::Clear(Color::hex(0x00ff00)), Cmd::Rect { r: Rect::new(0.0, 0.0, 360.0, 640.0), color: Color::hex(0x0000ff) }], &[RectPx::new(100, 100, 50, 50), RectPx::new(120, 130, 100, 60)]);
    let p = gpu.read_pixels(&t);
    let px = |x: usize, y: usize| &p[(y * W as usize + x) * 4..(y * W as usize + x) * 4 + 3];
    assert_eq!(px(5, 5), &[255, 0, 0]);
    assert_eq!(px(110, 110), &[0, 0, 255]);
    assert_eq!(px(200, 180), &[0, 0, 255]);
    assert_eq!(px(300, 300), &[255, 0, 0]);
}

#[test]
fn full_scene() {
    let glyphs: Vec<TexQuad> = (0..8).map(|i| TexQuad { dst: Rect::new(40.0 + i as f32 * 16.0, 300.0, 14.0, 18.0), uv: [0.0, 0.0, 1.0, 1.0] }).collect();
    let mut cmds = vec![Cmd::Clear(BG)];
    cmds.push(Cmd::shadow_dp(Rect::new(20.0, 40.0, 320.0, 160.0), 28.0, 4.0, 1.0));
    cmds.push(Cmd::RRect { r: Rect::new(20.0, 40.0, 320.0, 160.0), rad: [28.0; 4], fill: Color::hex(0x1b1b1f), stroke: Some((1.0, Color::hex(0x44474e))) });
    for i in 0..4 {
        cmds.push(Cmd::RRect { r: Rect::new(32.0 + i as f32 * 76.0, 60.0, 68.0, 68.0), rad: [34.0; 4], fill: if i == 1 { Color::hex(0xa8c7fa) } else { Color::hex(0x2b2d31) }, stroke: None });
        cmds.push(Cmd::Circle { cx: 66.0 + i as f32 * 76.0, cy: 94.0, r: 8.0, color: Color::hex(0xe3e2e6) });
    }
    cmds.push(Cmd::Line { x0: 40.0, y0: 150.0, x1: 320.0, y1: 150.0, width: 4.0, color: Color::hex(0x62656e) });
    cmds.push(Cmd::Glyphs { tex: TexKey(1), quads: glyphs, color: Color::hex(0xe3e2e6) });
    cmds.push(Cmd::PushClip(RectPx::new(20, 360, 320, 120)));
    for i in 0..6 {
        cmds.push(Cmd::RRect { r: Rect::new(24.0, 350.0 + i as f32 * 44.0, 312.0, 40.0), rad: [12.0; 4], fill: Color::hex(0x2b2d31), stroke: None });
        cmds.push(Cmd::Image { tex: TexKey(2), dst: Rect::new(34.0, 354.0 + i as f32 * 44.0, 32.0, 32.0), uv: [0.0, 0.0, 1.0, 1.0], alpha: 1.0, tint: Color::WHITE });
    }
    cmds.push(Cmd::PopClip);
    run("scene", cmds, 0.25, 0.004);
}
