//! Gpu: программа, буферы, исполнение списка команд.
use crate::api::*;
use crate::batch::*;
use crate::shaders::*;
use glow::HasContext;

/// Счётчики последнего кадра (для замеров/тестов).
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub draw_calls: u32,
    pub quads: u32,
    pub cmds_culled: u32,
}

/// Отложенный вызов кадра. Кадр сначала собирается целиком (вершины + этот список), потом одна заливка VBO
/// и все вызовы подряд: на тайловом Adreno правка буфера/текстуры между draw-ами заставляет драйвер сбросить
/// батч посреди кадра (полная выгрузка/загрузка тайловой памяти), что стоило ~10 мс на кадр шторки.
#[derive(Clone, Copy)]
enum Draw {
    Clear { sc: RectPx, rgba: [f32; 4] },
    /// `blend` — включён ли ONE, ONE_MINUS_SRC_ALPHA. false только у сплошной непрозрачной заливки.
    Quads { start: usize, n: usize, tex: Option<glow::Texture>, sc: RectPx, blend: bool },
}

pub struct Gpu {
    gl: GlRef,
    prog: glow::Program,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ibo: glow::Buffer,
    u_view: Option<glow::UniformLocation>,
    batch: Batch,
    src: Box<dyn TextureSource>,
    stats: Stats,
    // состояние кадра
    clips: Vec<RectPx>,
    base: RectPx,
    target_h: i32,
    cur_tex: Option<TexKey>,
    cur_tex_h: Option<glow::Texture>,
    draws: Vec<Draw>,
    seg_start: usize,
    /// Blend текущего незакрытого отрезка квадов. Смена — граница батча, как смена текстуры.
    seg_blend: bool,
    vbo_cap: usize,
}

struct NoTextures;
impl TextureSource for NoTextures {
    fn bind(&mut self, _: &glow::Context, _: TexKey) -> Option<TexBinding> {
        None
    }
}

fn compile(gl: &glow::Context, ty: u32, src: &str) -> Result<glow::Shader, String> {
    unsafe {
        let s = gl.create_shader(ty)?;
        gl.shader_source(s, src);
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            let l = gl.get_shader_info_log(s);
            gl.delete_shader(s);
            return Err(format!("шейдер не скомпилирован: {l}"));
        }
        Ok(s)
    }
}

impl Gpu {
    /// Создать на текущем GL-контексте (GLES 3.0+). Контекст обязан быть current.
    pub fn new(gl: GlRef) -> Result<Gpu, String> {
        unsafe {
            let vs = compile(&gl, glow::VERTEX_SHADER, VS)?;
            let fs = compile(&gl, glow::FRAGMENT_SHADER, FS)?;
            let prog = gl.create_program()?;
            gl.attach_shader(prog, vs);
            gl.attach_shader(prog, fs);
            let names = ["a_pos", "a_local", "a_kind", "a_a", "a_b", "a_c0", "a_c1"];
            for (i, n) in names.iter().enumerate() {
                gl.bind_attrib_location(prog, i as u32, n);
            }
            gl.link_program(prog);
            if !gl.get_program_link_status(prog) {
                return Err(format!("программа не слинкована: {}", gl.get_program_info_log(prog)));
            }
            gl.detach_shader(prog, vs);
            gl.detach_shader(prog, fs);
            gl.delete_shader(vs);
            gl.delete_shader(fs);
            let u_view = gl.get_uniform_location(prog, "u_view");
            let u_tex = gl.get_uniform_location(prog, "u_tex");
            gl.use_program(Some(prog));
            gl.uniform_1_i32(u_tex.as_ref(), 0);

            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_size(glow::ARRAY_BUFFER, (MAX_QUADS * 4) as i32 * VERTEX_STRIDE, glow::STREAM_DRAW);
            for i in 0..7 {
                gl.enable_vertex_attrib_array(i);
            }
            set_attribs(&gl, 0);

            let ibo = gl.create_buffer()?;
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ibo));
            let idx = make_indices();
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, as_bytes(&idx), glow::STATIC_DRAW);
            gl.bind_vertex_array(None);

            Ok(Gpu {
                gl,
                prog,
                vao,
                vbo,
                ibo,
                u_view,
                batch: Batch::new(),
                src: Box::new(NoTextures),
                stats: Stats::default(),
                clips: Vec::new(),
                base: RectPx::default(),
                target_h: 0,
                cur_tex: None,
                cur_tex_h: None,
                draws: Vec::new(),
                seg_start: 0,
                seg_blend: true,
                vbo_cap: MAX_QUADS * 4 * VERTEX_STRIDE as usize,
            })
        }
    }

    pub fn gl(&self) -> &GlRef {
        &self.gl
    }

    /// Подключить источник текстур (атлас агента T). По умолчанию -- пустой (Glyphs/Image пропускаются).
    pub fn set_texture_source(&mut self, s: Box<dyn TextureSource>) {
        self.src = s;
    }
    pub fn texture_source(&mut self) -> &mut dyn TextureSource {
        &mut *self.src
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Выполнить команды. `damage` -- области (px, y вниз), в которые разрешено писать; пусто = вся цель.
    /// Для простоты и единого scissor берётся ограничивающий прямоугольник всех областей.
    /// Состояние GL после вызова: наша программа/VAO остаются привязаны, scissor/blend включены.
    pub fn render(&mut self, target: &Target, cmds: &[Cmd], damage: &[RectPx]) {
        let full = RectPx::new(0, 0, target.w as i32, target.h as i32);
        let mut base = full;
        if let Some(first) = damage.first() {
            let mut u = *first;
            for d in &damage[1..] {
                let x0 = u.x.min(d.x);
                let y0 = u.y.min(d.y);
                let x1 = u.right().max(d.right());
                let y1 = u.bottom().max(d.bottom());
                u = RectPx::new(x0, y0, x1 - x0, y1 - y0);
            }
            base = u.intersect(&full);
        }
        self.stats = Stats::default();
        self.clips.clear();
        self.base = base;
        self.target_h = target.h as i32;
        self.cur_tex = None;
        self.cur_tex_h = None;
        self.batch.clear();
        self.draws.clear();
        self.seg_start = 0;
        self.seg_blend = true;
        if base.is_empty() {
            return;
        }
        let gl = self.gl.clone();
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, target.fbo);
            gl.viewport(0, 0, target.w as i32, target.h as i32);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::DITHER);
            gl.enable(glow::BLEND);
            gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.color_mask(true, true, true, true);
            gl.enable(glow::SCISSOR_TEST);
            gl.use_program(Some(self.prog));
            gl.uniform_2_f32(self.u_view.as_ref(), target.w as f32, target.h as f32);
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
        }
        self.src.begin_frame(&gl);
        // Старые очереди атласа — в begin_frame. Если страницы ещё не в GL, залить до сборки.
        if !self.src.ready() {
            self.src.flush_uploads(&gl);
        }
        // Фаза 1: сбор квадов. bind может вернуть None, если глиф встанет в очередь заливки.
        let mut missed: Vec<TexKey> = Vec::new();
        for c in cmds {
            if let Some(k) = self.cmd(c) {
                missed.push(k);
            }
        }
        self.src.flush_uploads(&gl);
        if !missed.is_empty() {
            // На GPU ещё ничего не ушло. Пересобираем вершины один раз: клип и порядок команд те же.
            // Добирать только пропуски в конец нельзя — глиф оказался бы поверх поздних команд.
            self.reset_build();
            for c in cmds {
                let _ = self.cmd(c);
            }
        }
        self.flush();
        // Фаза 2: одна заливка VBO, затем все вызовы. Пустой кадр поверх не рисуем.
        self.submit();
        self.src.end_frame(&gl);
        unsafe {
            gl.bind_vertex_array(None);
        }
    }

    fn submit(&mut self) {
        let gl = self.gl.clone();
        let th = self.target_h;
        let sc = |r: RectPx| unsafe { gl.scissor(r.x, th - r.bottom(), r.w.max(0), r.h.max(0)) };
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            let bytes = as_bytes(&self.batch.verts);
            // Не orphan каждый кадр: экран погашен, swap не завершён — драйвер копит копии VBO.
            match vbo_alloc(self.vbo_cap, bytes.len()) {
                VboAlloc::Reuse => {
                    if !bytes.is_empty() {
                        gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, bytes);
                    }
                }
                VboAlloc::Grow { cap } => {
                    gl.buffer_data_size(glow::ARRAY_BUFFER, cap as i32, glow::STREAM_DRAW);
                    gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, bytes);
                    self.vbo_cap = cap;
                }
            }
        }
        let mut bound: Option<glow::Texture> = None;
        // render() уже включил blend; после кадра он снова включён (контракт Gpu::render).
        let mut blend_on = true;
        for d in &self.draws {
            match *d {
                Draw::Clear { sc: r, rgba } => unsafe {
                    if blend_on {
                        gl.disable(glow::BLEND);
                        blend_on = false;
                    }
                    sc(r);
                    gl.clear_color(rgba[0], rgba[1], rgba[2], rgba[3]);
                    gl.clear(glow::COLOR_BUFFER_BIT);
                },
                Draw::Quads { start, n, tex, sc: r, blend } => unsafe {
                    if blend != blend_on {
                        if blend {
                            gl.enable(glow::BLEND);
                            gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
                        } else {
                            gl.disable(glow::BLEND);
                        }
                        blend_on = blend;
                    }
                    sc(r);
                    if tex.is_some() && tex != bound {
                        gl.bind_texture(glow::TEXTURE_2D, tex);
                        bound = tex;
                    }
                    set_attribs(&gl, start * 4 * VERTEX_STRIDE as usize);
                    gl.draw_elements(glow::TRIANGLES, (n * 6) as i32, glow::UNSIGNED_SHORT, 0);
                },
            }
        }
        if !blend_on {
            unsafe {
                gl.enable(glow::BLEND);
                gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            }
        }
        self.apply_scissor();
    }

    /// Прочитать цель целиком: RGBA, premultiplied, строки сверху вниз.
    pub fn read_pixels(&self, target: &Target) -> Vec<u8> {
        let (w, h) = (target.w as usize, target.h as usize);
        let mut buf = vec![0u8; w * h * 4];
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, target.fbo);
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
        }
        let mut out = vec![0u8; buf.len()];
        for y in 0..h {
            out[y * w * 4..(y + 1) * w * 4].copy_from_slice(&buf[(h - 1 - y) * w * 4..(h - y) * w * 4]);
        }
        out
    }

    fn cur_clip(&self) -> RectPx {
        self.clips.last().copied().unwrap_or(self.base)
    }

    fn apply_scissor(&self) {
        let c = self.cur_clip();
        unsafe {
            self.gl.scissor(c.x, self.target_h - c.bottom(), c.w.max(0), c.h.max(0));
        }
    }

    /// Виден ли bbox (x0,y0,x1,y1) в текущем клипе.
    fn vis(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
        let c = self.cur_clip();
        let v = !c.is_empty() && x1 > c.x as f32 && x0 < c.right() as f32 && y1 > c.y as f32 && y0 < c.bottom() as f32;
        if !v {
            self.stats.cmds_culled += 1;
        }
        v
    }

    /// Закрыть текущий отрезок квадов (текстура/клип меняются) в список вызовов.
    fn flush(&mut self) {
        let end = self.batch.quads();
        let n = end - self.seg_start;
        if n == 0 {
            return;
        }
        self.draws.push(Draw::Quads { start: self.seg_start, n, tex: self.cur_tex_h, sc: self.cur_clip(), blend: self.seg_blend });
        self.seg_start = end;
        self.stats.draw_calls += 1;
        self.stats.quads += n as u32;
    }

    /// Смена blend закрывает отрезок, как смена текстуры. Пустой отрезок только запоминает режим.
    fn set_blend(&mut self, blend: bool) {
        if self.batch.quads() > self.seg_start && self.seg_blend != blend {
            self.flush();
        }
        self.seg_blend = blend;
    }

    /// Сбросить сборку кадра, не трогая GL и уже не отправленный буфер (его ещё не было).
    fn reset_build(&mut self) {
        self.clips.clear();
        self.batch.clear();
        self.draws.clear();
        self.seg_start = 0;
        self.cur_tex = None;
        self.cur_tex_h = None;
        self.seg_blend = true;
        self.stats = Stats::default();
    }

    fn reserve(&mut self) {
        if self.batch.quads() - self.seg_start >= MAX_QUADS {
            self.flush();
        }
    }

    /// Привязать текстуру ключа; при смене -- flush. None -- пропустить команду.
    fn use_tex(&mut self, key: TexKey) -> Option<TexBinding> {
        let gl = self.gl.clone();
        let b = self.src.bind(&gl, key)?;
        if self.cur_tex != Some(key) {
            if self.cur_tex.is_some() {
                self.flush(); // фигуры без текстуры от привязки не зависят
            }
            self.cur_tex = Some(key);
            self.cur_tex_h = Some(b.tex);
        }
        Some(b)
    }

    /// None — команда принята (или пропущена по клипу/альфе). Some(key) — текстура ещё не в GL.
    fn cmd(&mut self, c: &Cmd) -> Option<TexKey> {
        match c {
            Cmd::Clear(col) => {
                self.flush();
                let a = col.a as f32 / 255.0;
                self.draws.push(Draw::Clear { sc: self.base, rgba: [col.r as f32 / 255.0 * a, col.g as f32 / 255.0 * a, col.b as f32 / 255.0 * a, a] });
            }
            Cmd::Rect { r, color } => {
                if color.a == 0 || r.w <= 0.0 || r.h <= 0.0 || !self.vis(r.x, r.y, r.x + r.w, r.y + r.h) {
                    return None;
                }
                // Сплошной квад без AA: a=255 покрывает каждый фрагмент, framebuffer можно не читать.
                self.set_blend(color.a != 255);
                self.reserve();
                self.batch.solid(r.x, r.y, r.w, r.h, col(*color));
            }
            Cmd::RRect { r, rad, fill, stroke } => {
                if r.w <= 0.0 || r.h <= 0.0 || rrect_no_paint(fill, stroke) {
                    return None;
                }
                if !self.vis(r.x - 1.0, r.y - 1.0, r.x + r.w + 1.0, r.y + r.h + 1.0) {
                    return None;
                }
                let fill_b = col(*fill);
                // Непрозрачный без обводки: рамка с AA (blend) + внутренняя заливка без blend.
                // Весь квад целиком без blend пробил бы дыру в паддинге, где покрытие 0.
                // Мелкие плитки не режем: смена blend на каждом rrect — отдельный draw,
                // а на Adreno граница draw сбрасывает тайловую память.
                if fill.a == 255 && stroke_absent(stroke) {
                    if let Some(split) = rrect_opaque_split(r.x, r.y, r.w, r.h, *rad) {
                        if split.solid.2 * split.solid.3 >= OPAQUE_SPLIT_MIN_PX {
                            self.set_blend(true);
                            for i in 0..split.n {
                                self.reserve();
                                self.batch.rrect_slice(r.x, r.y, r.w, r.h, *rad, fill_b, split.bands[i]);
                            }
                            self.set_blend(false);
                            self.reserve();
                            let (sx, sy, sw, sh) = split.solid;
                            self.batch.solid(sx, sy, sw, sh, fill_b);
                            return None;
                        }
                    }
                }
                self.set_blend(true);
                self.reserve();
                self.batch.rrect(r.x, r.y, r.w, r.h, *rad, fill_b, stroke.map(|(w, c)| (w, col(c))));
            }
            Cmd::Circle { cx, cy, r, color } => {
                if color.a == 0 || *r <= 0.0 || !self.vis(cx - r - 1.0, cy - r - 1.0, cx + r + 1.0, cy + r + 1.0) {
                    return None;
                }
                self.set_blend(true);
                self.reserve();
                self.batch.circle(*cx, *cy, *r, col(*color));
            }
            Cmd::Line { x0, y0, x1, y1, width, color } => {
                let e = width / 2.0 + 1.0;
                if color.a == 0 || !self.vis(x0.min(*x1) - e, y0.min(*y1) - e, x0.max(*x1) + e, y0.max(*y1) + e) {
                    return None;
                }
                self.set_blend(true);
                self.reserve();
                self.batch.line(*x0, *y0, *x1, *y1, *width, col(*color));
            }
            Cmd::Shadow { r, rad, blur, dy, alpha } => {
                let sigma = (blur / 2.0).max(0.5);
                let e = 3.0 * sigma + 1.0;
                if *alpha <= 0.0 || !self.vis(r.x - e, r.y + dy - e, r.x + r.w + e, r.y + dy + r.h + e) {
                    return None;
                }
                self.set_blend(true);
                self.reserve();
                self.batch.shadow(r.x, r.y + dy, r.w, r.h, *rad, sigma, [0, 0, 0, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8]);
            }
            Cmd::Glyphs { tex, quads, color } => {
                if color.a == 0 || quads.is_empty() {
                    return None;
                }
                self.set_blend(true);
                let Some(b) = self.use_tex(*tex) else { return Some(*tex); };
                let r8 = b.format == TexFormat::R8;
                for q in quads {
                    if !self.vis(q.dst.x, q.dst.y, q.dst.x + q.dst.w, q.dst.y + q.dst.h) {
                        continue;
                    }
                    self.reserve();
                    self.batch.tex(q.dst, q.uv, r8, col(*color));
                }
            }
            Cmd::Image { tex, dst, uv, alpha, tint } => {
                if *alpha <= 0.0 || !self.vis(dst.x, dst.y, dst.x + dst.w, dst.y + dst.h) {
                    return None;
                }
                self.set_blend(true);
                let Some(b) = self.use_tex(*tex) else { return Some(*tex); };
                let r8 = b.format == TexFormat::R8;
                let mut c = col(*tint);
                let a = if r8 { tint.a as f32 / 255.0 * alpha } else { *alpha };
                c[3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
                self.reserve();
                self.batch.tex(*dst, *uv, r8, c);
            }
            Cmd::PushClip(r) => {
                self.flush();
                let c = r.intersect(&self.cur_clip());
                self.clips.push(c);
            }
            Cmd::PopClip => {
                self.flush(); // батч нарисован под старым клипом
                self.clips.pop();
            }
        }
        None
    }
}

/// Площадь сплошной внутренности, с которой выгодно отключить blend.
/// Ниже — один квад в общем батче (плитки шторки ~сотни px, не миллион).
const OPAQUE_SPLIT_MIN_PX: f32 = 100_000.0;

fn opaque_split_worth(r: &Rect, rad: [f32; 4]) -> bool {
    rrect_opaque_split(r.x, r.y, r.w, r.h, rad)
        .is_some_and(|s| s.solid.2 * s.solid.3 >= OPAQUE_SPLIT_MIN_PX)
}

fn stroke_absent(stroke: &Option<(f32, Color)>) -> bool {
    match stroke {
        None => true,
        Some((w, c)) => *w <= 0.0 || c.a == 0,
    }
}

fn rrect_no_paint(fill: &Color, stroke: &Option<(f32, Color)>) -> bool {
    fill.a == 0 && stroke.map_or(true, |s| s.1.a == 0 || s.0 <= 0.0)
}

/// Куда класть байты кадра: в уже выделенный VBO или в новый буфер большего размера.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VboAlloc {
    Reuse,
    Grow { cap: usize },
}

/// `len == 0` и `len <= cap` — переиспользование. Рост только если данных больше текущего cap.
pub(crate) fn vbo_alloc(cap: usize, len: usize) -> VboAlloc {
    if len == 0 || len <= cap {
        VboAlloc::Reuse
    } else {
        VboAlloc::Grow { cap: len }
    }
}

/// Флаги blend подряд идущих команд (true = смешивание включено), без GL и без клипа.
/// Смена флага — граница батча. Клип и текстура тоже режут draw, но режим blend не меняют.
#[cfg(test)]
pub fn plan_blend_spans(cmds: &[Cmd]) -> Vec<bool> {
    let mut spans = Vec::new();
    for c in cmds {
        for &b in cmd_blend_seq(c) {
            if spans.last().copied() != Some(b) {
                spans.push(b);
            }
        }
    }
    spans
}

#[cfg(test)]
fn cmd_blend_seq(c: &Cmd) -> &'static [bool] {
    match c {
        Cmd::Clear(_) | Cmd::PushClip(_) | Cmd::PopClip => &[],
        Cmd::Rect { r, color } => {
            if color.a == 0 || r.w <= 0.0 || r.h <= 0.0 {
                &[]
            } else if color.a == 255 {
                &[false]
            } else {
                &[true]
            }
        }
        Cmd::RRect { r, rad, fill, stroke } => {
            if r.w <= 0.0 || r.h <= 0.0 || rrect_no_paint(fill, stroke) {
                &[]
            } else if fill.a == 255 && stroke_absent(stroke) && opaque_split_worth(r, *rad) {
                // Сначала рамка со смешиванием, затем сплошная внутренность.
                &[true, false]
            } else {
                &[true]
            }
        }
        Cmd::Circle { r, color, .. } => {
            if color.a == 0 || *r <= 0.0 { &[] } else { &[true] }
        }
        Cmd::Line { color, .. } => {
            if color.a == 0 { &[] } else { &[true] }
        }
        Cmd::Shadow { alpha, .. } => {
            if *alpha <= 0.0 { &[] } else { &[true] }
        }
        Cmd::Glyphs { quads, color, .. } => {
            if color.a == 0 || quads.is_empty() { &[] } else { &[true] }
        }
        Cmd::Image { alpha, .. } => {
            if *alpha <= 0.0 { &[] } else { &[true] }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_then_translucent_rect_two_blend_spans() {
        let cmds = [
            Cmd::Rect { r: Rect::new(0.0, 0.0, 40.0, 20.0), color: Color::rgba(10, 20, 30, 255) },
            Cmd::Rect { r: Rect::new(0.0, 0.0, 40.0, 20.0), color: Color::rgba(10, 20, 30, 128) },
        ];
        let spans = plan_blend_spans(&cmds);
        assert_eq!(spans.len(), 2, "непрозрачный и полупрозрачный — два участка");
        assert!(!spans[0], "a=255 без blend");
        assert!(spans[1], "a<255 со смешиванием");
    }

    #[test]
    fn two_opaque_rects_share_span() {
        let cmds = [
            Cmd::Rect { r: Rect::new(0.0, 0.0, 10.0, 10.0), color: Color::WHITE },
            Cmd::Rect { r: Rect::new(5.0, 5.0, 10.0, 10.0), color: Color::BLACK },
        ];
        assert_eq!(plan_blend_spans(&cmds), vec![false]);
    }

    #[test]
    fn opaque_rrect_frame_then_solid() {
        // Панель крупнее порога: рамка со смешиванием, внутренность без.
        let cmds = [
            Cmd::RRect { r: Rect::new(0.0, 0.0, 800.0, 400.0), rad: [16.0; 4], fill: Color::WHITE, stroke: None },
            Cmd::Rect { r: Rect::new(0.0, 0.0, 8.0, 8.0), color: Color::BLACK },
        ];
        assert_eq!(plan_blend_spans(&cmds), vec![true, false]);
        // Плитка остаётся одним участком со смешиванием и не режет соседний батч.
        let tile = [Cmd::RRect {
            r: Rect::new(0.0, 0.0, 28.0, 28.0),
            rad: [8.0; 4],
            fill: Color::WHITE,
            stroke: None,
        }];
        assert_eq!(plan_blend_spans(&tile), vec![true]);
        let stroke = [Cmd::RRect {
            r: Rect::new(0.0, 0.0, 800.0, 400.0),
            rad: [16.0; 4],
            fill: Color::WHITE,
            stroke: Some((2.0, Color::BLACK)),
        }];
        assert_eq!(plan_blend_spans(&stroke), vec![true]);
    }

    #[test]
    fn vbo_reuses_when_len_fits_cap() {
        assert_eq!(vbo_alloc(64, 64), VboAlloc::Reuse);
        assert_eq!(vbo_alloc(64, 1), VboAlloc::Reuse);
    }

    #[test]
    fn vbo_grows_when_len_exceeds_cap() {
        match vbo_alloc(64, 65) {
            VboAlloc::Grow { cap } => assert!(cap >= 65, "новый cap не меньше запроса"),
            VboAlloc::Reuse => panic!("len > cap должен расти"),
        }
        match vbo_alloc(0, 8) {
            VboAlloc::Grow { cap } => assert!(cap >= 8),
            VboAlloc::Reuse => panic!("пустой cap при ненулевой длине должен расти"),
        }
    }

    #[test]
    fn vbo_zero_len_does_not_grow() {
        assert_eq!(vbo_alloc(0, 0), VboAlloc::Reuse);
        assert_eq!(vbo_alloc(128, 0), VboAlloc::Reuse);
    }
}

/// Указатели атрибутов (pos, local, kind, a, b, c0, c1) с базовым смещением: так один статический u16-индекс
/// рисует любой отрезок большого VBO без glDrawElementsBaseVertex (его нет в GLES 3.0).
unsafe fn set_attribs(gl: &glow::Context, base: usize) {
    let b = base as i32;
    let f = glow::FLOAT;
    gl.vertex_attrib_pointer_f32(0, 2, f, false, VERTEX_STRIDE, b);
    gl.vertex_attrib_pointer_f32(1, 2, f, false, VERTEX_STRIDE, b + 8);
    gl.vertex_attrib_pointer_f32(2, 1, f, false, VERTEX_STRIDE, b + 16);
    gl.vertex_attrib_pointer_f32(3, 4, f, false, VERTEX_STRIDE, b + 20);
    gl.vertex_attrib_pointer_f32(4, 4, f, false, VERTEX_STRIDE, b + 36);
    gl.vertex_attrib_pointer_f32(5, 4, glow::UNSIGNED_BYTE, true, VERTEX_STRIDE, b + 52);
    gl.vertex_attrib_pointer_f32(6, 4, glow::UNSIGNED_BYTE, true, VERTEX_STRIDE, b + 56);
}

fn as_bytes<T>(s: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(s.as_ptr() as *const u8, std::mem::size_of_val(s)) }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_program(self.prog);
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_buffer(self.vbo);
            self.gl.delete_buffer(self.ibo);
        }
    }
}
