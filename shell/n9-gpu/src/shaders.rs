//! Убер-шейдер (GLSL ES 3.00). Все примитивы -- один программный объект, вид выбирает атрибут kind.
//! Вывод -- premultiplied alpha. Полупрозрачное смешивается (ONE, ONE_MINUS_SRC_ALPHA);
//! сплошной непрозрачный квад может идти с выключенным blend (тогда a=1 просто замещает пиксель).

pub const K_RRECT: f32 = 0.0;
pub const K_CIRCLE: f32 = 1.0;
pub const K_LINE: f32 = 2.0;
pub const K_SHADOW: f32 = 3.0;
pub const K_TEX_RGBA: f32 = 4.0;
pub const K_TEX_R8: f32 = 5.0;
pub const K_SOLID: f32 = 6.0;

pub const VS: &str = r#"#version 300 es
precision highp float;
uniform vec2 u_view; // размер цели в пикселях
in vec2 a_pos;
in vec2 a_local;
in float a_kind;
in vec4 a_a;
in vec4 a_b;
in vec4 a_c0;
in vec4 a_c1;
out vec2 v_local;
out vec2 v_pos;
flat out float v_kind;
flat out vec4 v_a;
flat out vec4 v_b;
flat out vec4 v_c0;
flat out vec4 v_c1;
void main() {
    v_local = a_local;
    v_pos = a_pos;
    v_kind = a_kind;
    v_a = a_a;
    v_b = a_b;
    v_c0 = a_c0;
    v_c1 = a_c1;
    gl_Position = vec4(a_pos.x * 2.0 / u_view.x - 1.0, 1.0 - a_pos.y * 2.0 / u_view.y, 0.0, 1.0);
}
"#;

pub const FS: &str = r#"#version 300 es
// highp на позицию и SDF: при 2340px mediump сдвигает край на целый пиксель.
// mediump хватило бы только на uv, но uv делит интерполятор с local SDF.
precision highp float;
uniform sampler2D u_tex;
in vec2 v_local;
in vec2 v_pos;
flat in float v_kind;
flat in vec4 v_a;
flat in vec4 v_b;
flat in vec4 v_c0;
flat in vec4 v_c1;
out vec4 o;

vec4 premul(vec4 c) { return vec4(c.rgb * c.a, c.a); }

float cov(float d) { return clamp(0.5 - d, 0.0, 1.0); }

// SDF скруглённого прямоугольника, радиусы по углам: b = (tl, tr, br, bl), a.xy = полуразмеры.
float sd_rrect(vec2 p, vec2 h, vec4 rad) {
    float r = p.x > 0.0 ? (p.y > 0.0 ? rad.z : rad.y) : (p.y > 0.0 ? rad.w : rad.x);
    vec2 q = abs(p) - h + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

float sd_segment(vec2 p, vec2 a, vec2 b) {
    vec2 pa = p - a, ba = b - a;
    float l = dot(ba, ba);
    float t = l > 0.0 ? clamp(dot(pa, ba) / l, 0.0, 1.0) : 0.0;
    return length(pa - ba * t);
}

// erf (Abramowitz-Stegun 7.1.27), ошибка < 5e-4. Векторная форма сохранена.
vec2 erf2(vec2 x) {
    vec2 s = sign(x);
    vec2 a = abs(x);
    vec2 t = 1.0 + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
    t *= t;
    t *= t;
    return s - s / t;
}

float erf(float x) {
    return erf2(vec2(x, 0.0)).x;
}

// Одна erf по SDF скруглённого прямоугольника (полуразмер hs, радиус corner).
// sd_rrect сам вычитает радиус из полуразмера — передаём hs, не hs-corner.
// Внутри sd<0 → покрытие ~1; на границе 0.5; дальше 3 sigma снаружи ~0.
float rrect_shadow(vec2 p, vec2 hs, float sigma, float corner) {
    float sd = sd_rrect(p, hs, vec4(corner));
    return clamp(0.5 * (1.0 - erf(sd / (sigma * 1.41421356))), 0.0, 1.0);
}

void main() {
    int k = int(v_kind + 0.5);
    vec4 c;
    if (k == 0) { // RRECT: a=(hx,hy,stroke_w,_), b=radii, c0=fill, c1=stroke
        float d = sd_rrect(v_local, v_a.xy, v_b);
        float cf = cov(d);
        c = premul(v_c0) * cf;
        if (v_a.z > 0.0) {
            float cs = cf * clamp(0.5 + d + v_a.z, 0.0, 1.0);
            vec4 s = premul(v_c1) * cs;
            c = s + c * (1.0 - s.a);
        }
    } else if (k == 1) { // CIRCLE
        c = premul(v_c0) * cov(length(v_local) - v_a.x);
    } else if (k == 2) { // LINE: a=(x0,y0,x1,y1), b.x=half width
        c = premul(v_c0) * cov(sd_segment(v_pos, v_a.xy, v_a.zw) - v_b.x);
    } else if (k == 3) { // SHADOW: a=(hx,hy,corner,sigma)
        float s = rrect_shadow(v_local, v_a.xy, v_a.w, v_a.z);
        c = premul(v_c0) * clamp(s, 0.0, 1.0);
    } else if (k == 4) { // RGBA premult texture * alpha (c0.a)
        c = texture(u_tex, v_local) * v_c0.a;
    } else if (k == 5) { // R8 покрытие * цвет
        c = premul(v_c0) * texture(u_tex, v_local).r;
    } else { // SOLID
        c = premul(v_c0);
    }
    o = c;
}
"#;

#[cfg(test)]
mod tests {
    use super::FS;

    /// Та же Abramowitz–Stegun, что `erf2` в шейдере. sign(0) = 0, как в GLSL.
    fn erf_as(x: f32) -> f32 {
        let s = if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 };
        let a = x.abs();
        let mut t = 1.0 + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
        t *= t;
        t *= t;
        s - s / t
    }

    fn sd_rrect(p: [f32; 2], h: [f32; 2], corner: f32) -> f32 {
        let r = corner;
        let qx = p[0].abs() - h[0] + r;
        let qy = p[1].abs() - h[1] + r;
        qx.max(qy).min(0.0) + (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - r
    }

    fn shadow_cov(sd: f32, sigma: f32) -> f32 {
        (0.5 * (1.0 - erf_as(sd / (sigma * 1.41421356)))).clamp(0.0, 1.0)
    }

    #[test]
    fn shadow_erf_edge_and_tail() {
        assert!(!FS.contains("for ("), "в шейдере не должно остаться цикла тени");
        assert!(FS.contains("sd_rrect(p, hs, vec4(corner))"));
        assert!(FS.contains("1.41421356"));

        let hs = [10.0, 8.0];
        let corner = 3.0;
        let sigma = 2.0;
        let sd0 = sd_rrect([hs[0], 0.0], hs, corner);
        assert!(sd0.abs() < 1e-4, "sd на прямом крае {sd0}");
        let c0 = shadow_cov(sd0, sigma);
        assert!((c0 - 0.5).abs() <= 0.05, "на крае покрытие {c0}, ждали 0.5±0.05");

        let sd3 = sd_rrect([hs[0] + 3.0 * sigma, 0.0], hs, corner);
        assert!((sd3 - 3.0 * sigma).abs() < 1e-3, "sd снаружи {sd3}");
        let c3 = shadow_cov(sd3, sigma);
        assert!(c3 < 0.02, "на 3 sigma снаружи покрытие {c3}");

        let sdin = sd_rrect([0.0, 0.0], hs, corner);
        assert!(sdin < 0.0);
        assert!(shadow_cov(sdin, sigma) > 0.95, "внутри фигуры покрытие почти 1");

        // Точка на дуге угла: покрытие тоже около 0.5.
        let r = corner;
        let k = 0.70710678 * r;
        let pc = [hs[0] - r + k, hs[1] - r + k];
        let sdc = sd_rrect(pc, hs, corner);
        assert!(sdc.abs() < 0.02, "sd на дуге {sdc}");
        assert!((shadow_cov(sdc, sigma) - 0.5).abs() <= 0.05);
    }
}
