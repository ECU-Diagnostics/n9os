// Мини-декодер JPEG для миниатюр: baseline/расширенный последовательный, Хаффман, 8 бит, 1 или 3 компоненты,
// любая субдискретизация, интервалы перезапуска, ориентация EXIF. Написан по спецификации ITU-T T.81 с нуля.
// Масштаб: IDCT 1/8, 1/4, 1/2 или 1/1 — раскладка 4000×3000 в миниатюру 176 px занимает доли секунды и мало памяти.
// Прогрессивные и арифметические файлы не поддерживаются (Err) — вызывающий рисует обычный значок.

pub struct Decoded {
    pub w: u32,
    pub h: u32,
    /// RGBA, непрозрачный.
    pub rgba: Vec<u8>,
}

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50,
    43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone)]
struct Huff {
    fast: Vec<u16>, // 9 бит: (длина << 8) | символ, 0 — нет
    maxcode: [i32; 18],
    valptr: [i32; 17],
    mincode: [i32; 17],
    vals: Vec<u8>,
}

impl Huff {
    fn build(counts: &[u8; 16], vals: Vec<u8>) -> Huff {
        let mut h = Huff { fast: vec![0; 512], maxcode: [-1; 18], valptr: [0; 17], mincode: [0; 17], vals };
        let mut code = 0i32;
        let mut k = 0i32;
        for l in 1..=16usize {
            h.valptr[l] = k;
            h.mincode[l] = code;
            let n = counts[l - 1] as i32;
            if n > 0 {
                if l <= 9 {
                    for i in 0..n {
                        let c = (code + i) as usize;
                        let sym = h.vals.get((k + i) as usize).copied().unwrap_or(0);
                        let lo = c << (9 - l);
                        for f in lo..(lo + (1 << (9 - l))).min(512) {
                            h.fast[f] = ((l as u16) << 8) | sym as u16;
                        }
                    }
                }
                code += n;
                k += n;
                h.maxcode[l] = code - 1;
            }
            code <<= 1;
        }
        h.maxcode[17] = i32::MAX;
        h
    }
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    buf: u64,
    n: u32,
    marker: bool,
}

impl<'a> Bits<'a> {
    fn fill(&mut self) {
        while self.n <= 56 {
            let mut b = 0u8;
            if !self.marker && self.pos < self.d.len() {
                b = self.d[self.pos];
                if b == 0xFF {
                    let nx = self.d.get(self.pos + 1).copied().unwrap_or(0xD9);
                    if nx == 0 {
                        self.pos += 2;
                    } else {
                        self.marker = true;
                        b = 0;
                    }
                } else {
                    self.pos += 1;
                }
            } else {
                self.marker = true;
            }
            self.buf = (self.buf << 8) | b as u64;
            self.n += 8;
        }
    }

    fn get(&mut self, k: u32) -> i32 {
        if k == 0 {
            return 0;
        }
        if self.n < k {
            self.fill();
        }
        self.n -= k;
        ((self.buf >> self.n) & ((1u64 << k) - 1)) as i32
    }

    fn sym(&mut self, h: &Huff) -> Result<u8, &'static str> {
        if self.n < 16 {
            self.fill();
        }
        let p16 = ((self.buf >> (self.n - 16)) & 0xFFFF) as usize;
        let f = h.fast[p16 >> 7];
        if f != 0 {
            self.n -= (f >> 8) as u32;
            return Ok(f as u8);
        }
        for l in 10..=16usize {
            let code = (p16 >> (16 - l)) as i32;
            if h.maxcode[l] >= 0 && code <= h.maxcode[l] && code >= h.mincode[l] {
                self.n -= l as u32;
                let i = h.valptr[l] + code - h.mincode[l];
                return h.vals.get(i as usize).copied().ok_or("bad huffman");
            }
        }
        Err("bad huffman code")
    }

    fn restart(&mut self) {
        self.n = 0;
        self.buf = 0;
        self.marker = false;
        while self.pos + 1 < self.d.len() {
            if self.d[self.pos] == 0xFF && (0xD0..=0xD7).contains(&self.d[self.pos + 1]) {
                self.pos += 2;
                return;
            }
            if self.d[self.pos] == 0xFF && self.d[self.pos + 1] != 0 && self.d[self.pos + 1] != 0xFF {
                return; // иной маркер — конец данных
            }
            self.pos += 1;
        }
    }
}

#[derive(Clone, Default)]
struct Comp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    td: usize,
    ta: usize,
    bw: usize,
    bh: usize,
}

fn be16(d: &[u8], p: usize) -> Option<usize> {
    Some(((*d.get(p)? as usize) << 8) | *d.get(p + 1)? as usize)
}

/// Ориентация EXIF (1..8) из сегмента APP1; 1 — нет.
fn exif_orientation(seg: &[u8]) -> u8 {
    if seg.len() < 14 || &seg[0..6] != b"Exif\0\0" {
        return 1;
    }
    let t = &seg[6..];
    let le = match &t[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return 1,
    };
    let r16 = |p: usize| -> Option<u32> {
        let a = *t.get(p)? as u32;
        let b = *t.get(p + 1)? as u32;
        Some(if le { a | (b << 8) } else { (a << 8) | b })
    };
    let r32 = |p: usize| -> Option<u32> {
        let (a, b) = (r16(p)?, r16(p + 2)?);
        Some(if le { a | (b << 16) } else { (a << 16) | b })
    };
    let Some(ifd) = r32(4) else { return 1 };
    let Some(n) = r16(ifd as usize) else { return 1 };
    for i in 0..n as usize {
        let e = ifd as usize + 2 + i * 12;
        if r16(e) == Some(0x0112) {
            return r16(e + 8).filter(|v| (1..=8).contains(v)).unwrap_or(1) as u8;
        }
    }
    1
}

struct Header {
    w: usize,
    h: usize,
    comps: Vec<Comp>,
    q: [[i32; 64]; 4],
    dc: [Option<Huff>; 4],
    ac: [Option<Huff>; 4],
    dri: usize,
    orient: u8,
    scan_pos: usize,
}

fn parse(d: &[u8], need_scan: bool) -> Result<Header, &'static str> {
    if d.len() < 4 || d[0] != 0xFF || d[1] != 0xD8 {
        return Err("not jpeg");
    }
    let mut hd = Header { w: 0, h: 0, comps: vec![], q: [[1; 64]; 4], dc: [None, None, None, None], ac: [None, None, None, None], dri: 0, orient: 1, scan_pos: 0 };
    let mut p = 2;
    loop {
        while p < d.len() && d[p] != 0xFF {
            p += 1;
        }
        while p < d.len() && d[p] == 0xFF {
            p += 1;
        }
        let m = *d.get(p).ok_or("eof")?;
        p += 1;
        if m == 0xD9 {
            return Err("no scan");
        }
        if m == 0x01 || (0xD0..=0xD7).contains(&m) || m == 0 {
            continue;
        }
        let len = be16(d, p).ok_or("eof")?;
        if len < 2 || p + len > d.len() {
            return Err("bad segment");
        }
        let seg = &d[p + 2..p + len];
        match m {
            0xE1 => hd.orient = exif_orientation(seg),
            0xDB => {
                let mut s = seg;
                while !s.is_empty() {
                    let (pq, tq) = (s[0] >> 4, (s[0] & 15) as usize);
                    let sz = if pq == 0 { 64 } else { 128 };
                    if tq > 3 || s.len() < 1 + sz {
                        return Err("bad dqt");
                    }
                    for i in 0..64 {
                        let v = if pq == 0 { s[1 + i] as i32 } else { ((s[1 + 2 * i] as i32) << 8) | s[2 + 2 * i] as i32 };
                        hd.q[tq][ZIGZAG[i]] = v;
                    }
                    s = &s[1 + sz..];
                }
            }
            0xC0 | 0xC1 => {
                if seg.len() < 6 || seg[0] != 8 {
                    return Err("only 8-bit");
                }
                hd.h = ((seg[1] as usize) << 8) | seg[2] as usize;
                hd.w = ((seg[3] as usize) << 8) | seg[4] as usize;
                let nc = seg[5] as usize;
                if hd.w == 0 || hd.h == 0 || !(nc == 1 || nc == 3) || seg.len() < 6 + nc * 3 {
                    return Err("bad sof");
                }
                hd.comps = (0..nc)
                    .map(|i| {
                        let b = &seg[6 + i * 3..];
                        Comp { id: b[0], h: (b[1] >> 4) as usize, v: (b[1] & 15) as usize, tq: (b[2] & 3) as usize, ..Default::default() }
                    })
                    .collect();
                if hd.comps.iter().any(|c| c.h == 0 || c.h > 4 || c.v == 0 || c.v > 4) {
                    return Err("bad sampling");
                }
                if !need_scan {
                    return Ok(hd);
                }
            }
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return Err("unsupported jpeg kind"),
            0xC4 => {
                let mut s = seg;
                while s.len() >= 17 {
                    let (tc, th) = (s[0] >> 4, (s[0] & 15) as usize);
                    let mut counts = [0u8; 16];
                    counts.copy_from_slice(&s[1..17]);
                    let total: usize = counts.iter().map(|&c| c as usize).sum();
                    if th > 3 || s.len() < 17 + total {
                        return Err("bad dht");
                    }
                    let h = Huff::build(&counts, s[17..17 + total].to_vec());
                    if tc == 0 {
                        hd.dc[th] = Some(h);
                    } else {
                        hd.ac[th] = Some(h);
                    }
                    s = &s[17 + total..];
                }
            }
            0xDD => hd.dri = be16(seg, 0).unwrap_or(0),
            0xDA => {
                if hd.comps.is_empty() {
                    return Err("sos before sof");
                }
                let ns = *seg.first().ok_or("bad sos")? as usize;
                if ns != hd.comps.len() || seg.len() < 1 + ns * 2 + 3 {
                    return Err("non-interleaved scans unsupported");
                }
                for i in 0..ns {
                    let id = seg[1 + i * 2];
                    let t = seg[2 + i * 2];
                    let c = hd.comps.iter_mut().find(|c| c.id == id).ok_or("bad scan comp")?;
                    c.td = (t >> 4) as usize & 3;
                    c.ta = (t & 15) as usize & 3;
                }
                hd.scan_pos = p + len;
                return Ok(hd);
            }
            _ => {}
        }
        p += len;
    }
}

pub fn dimensions(d: &[u8]) -> Option<(u32, u32)> {
    let h = parse(d, false).ok()?;
    Some((h.w as u32, h.h as u32))
}

/// Таблица одномерного приведённого IDCT: t[x][u] = C(u)·cos((2x+1)uπ/2N), C(0)=1/√2. Итог: f = ¼ ΣΣ t t F.
fn idct_table(n: usize) -> Vec<f32> {
    let mut t = vec![0f32; n * n];
    for x in 0..n {
        for u in 0..n {
            let c = if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
            t[x * n + u] = c * (((2 * x + 1) as f32 * u as f32 * std::f32::consts::PI) / (2.0 * n as f32)).cos();
        }
    }
    t
}

fn idct_block(coef: &[i32; 64], n: usize, t: &[f32], out: &mut [u8], stride: usize) {
    if n == 1 {
        out[0] = ((coef[0] as f32 / 8.0) + 128.5).clamp(0.0, 255.0) as u8;
        return;
    }
    // строки: tmp[v][x] = Σ_u t[x][u] F[v][u]
    let mut tmp = [0f32; 64];
    for v in 0..n {
        for x in 0..n {
            let mut s = 0f32;
            for u in 0..n {
                s += t[x * n + u] * coef[v * 8 + u] as f32;
            }
            tmp[v * 8 + x] = s;
        }
    }
    for y in 0..n {
        for x in 0..n {
            let mut s = 0f32;
            for v in 0..n {
                s += t[y * n + v] * tmp[v * 8 + x];
            }
            out[y * stride + x] = (s * 0.25 + 128.5).clamp(0.0, 255.0) as u8;
        }
    }
}

/// Декодировать с масштабом, дающим меньшую сторону не меньше `target` px (если файл крупнее). `target` 0 — полный размер.
pub fn decode(d: &[u8], target: u32) -> Result<Decoded, &'static str> {
    let hd = parse(d, true)?;
    let (w, h) = (hd.w, hd.h);
    if w * h > 100_000_000 {
        return Err("too large");
    }
    let n = {
        let m = w.min(h);
        let mut n = 8;
        for cand in [1usize, 2, 4] {
            if target > 0 && m * cand / 8 >= target as usize {
                n = cand;
                break;
            }
        }
        n
    };
    let hmax = hd.comps.iter().map(|c| c.h).max().unwrap();
    let vmax = hd.comps.iter().map(|c| c.v).max().unwrap();
    let mcux = (w + 8 * hmax - 1) / (8 * hmax);
    let mcuy = (h + 8 * vmax - 1) / (8 * vmax);
    let mut comps = hd.comps.clone();
    for c in comps.iter_mut() {
        c.bw = mcux * c.h;
        c.bh = mcuy * c.v;
    }
    let mut planes: Vec<Vec<u8>> = comps.iter().map(|c| vec![0u8; c.bw * n * c.bh * n]).collect();
    let table = idct_table(n);
    let mut bits = Bits { d, pos: hd.scan_pos, buf: 0, n: 0, marker: false };
    let mut pred = vec![0i32; comps.len()];
    let mut left = hd.dri;
    let mut coef = [0i32; 64];
    for my in 0..mcuy {
        for mx in 0..mcux {
            if hd.dri > 0 && left == 0 {
                bits.restart();
                pred.iter_mut().for_each(|p| *p = 0);
                left = hd.dri;
            }
            for (ci, c) in comps.iter().enumerate() {
                let dc = hd.dc[c.td].as_ref().ok_or("no dc table")?;
                let ac = hd.ac[c.ta].as_ref().ok_or("no ac table")?;
                let q = &hd.q[c.tq];
                for by in 0..c.v {
                    for bx in 0..c.h {
                        coef.iter_mut().for_each(|v| *v = 0);
                        let s = bits.sym(dc)? as u32;
                        if s > 15 {
                            return Err("bad dc");
                        }
                        let mut diff = bits.get(s);
                        if s > 0 && diff < (1 << (s - 1)) {
                            diff -= (1 << s) - 1;
                        }
                        pred[ci] += diff;
                        coef[0] = pred[ci] * q[0];
                        let mut k = 1;
                        while k < 64 {
                            let rs = bits.sym(ac)?;
                            let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
                            if s == 0 {
                                if r == 15 {
                                    k += 16;
                                    continue;
                                }
                                break;
                            }
                            k += r;
                            if k > 63 {
                                break;
                            }
                            let mut v = bits.get(s);
                            if v < (1 << (s - 1)) {
                                v -= (1 << s) - 1;
                            }
                            let z = ZIGZAG[k];
                            coef[z] = v * q[z];
                            k += 1;
                        }
                        let (px, py) = ((mx * c.h + bx) * n, (my * c.v + by) * n);
                        let stride = c.bw * n;
                        idct_block(&coef, n, &table, &mut planes[ci][py * stride + px..], stride);
                    }
                }
            }
            left = left.saturating_sub(1);
        }
        if bits.marker && bits.n == 0 && bits.pos >= d.len() {
            break;
        }
    }
    // сборка RGB
    let (ow, oh) = ((w * n + 7) / 8, (h * n + 7) / 8);
    let mut rgba = vec![255u8; ow * oh * 4];
    let strides: Vec<usize> = comps.iter().map(|c| c.bw * n).collect();
    for y in 0..oh {
        for x in 0..ow {
            let mut s = [0i32; 3];
            for (ci, c) in comps.iter().enumerate() {
                let sx = (x * c.h / hmax).min(c.bw * n - 1);
                let sy = (y * c.v / vmax).min(c.bh * n - 1);
                s[ci] = planes[ci][sy * strides[ci] + sx] as i32;
            }
            let o = (y * ow + x) * 4;
            if comps.len() == 1 {
                rgba[o] = s[0] as u8;
                rgba[o + 1] = s[0] as u8;
                rgba[o + 2] = s[0] as u8;
            } else {
                let (yy, cb, cr) = (s[0], s[1] - 128, s[2] - 128);
                rgba[o] = (yy + ((91881 * cr) >> 16)).clamp(0, 255) as u8;
                rgba[o + 1] = (yy - ((22554 * cb + 46802 * cr) >> 16)).clamp(0, 255) as u8;
                rgba[o + 2] = (yy + ((116130 * cb) >> 16)).clamp(0, 255) as u8;
            }
        }
    }
    Ok(orient(Decoded { w: ow as u32, h: oh as u32, rgba }, hd.orient))
}

/// Применить ориентацию EXIF (1..8) к уже небольшому растру.
fn orient(img: Decoded, o: u8) -> Decoded {
    if o <= 1 {
        return img;
    }
    let (w, h) = (img.w as usize, img.h as usize);
    let swap = matches!(o, 5..=8);
    let (nw, nh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..h {
        for x in 0..w {
            // (x, y) исходника → (dx, dy) результата
            let (dx, dy) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let (s, t) = ((y * w + x) * 4, (dy * nw + dx) * 4);
            out[t..t + 4].copy_from_slice(&img.rgba[s..s + 4]);
        }
    }
    Decoded { w: nw as u32, h: nh as u32, rgba: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(n: &str) -> Vec<u8> {
        std::fs::read(format!("{}/src/files/testdata/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn px(d: &Decoded, x: u32, y: u32) -> [i32; 3] {
        let o = ((y * d.w + x) * 4) as usize;
        [d.rgba[o] as i32, d.rgba[o + 1] as i32, d.rgba[o + 2] as i32]
    }

    fn near(a: [i32; 3], b: [i32; 3], tol: i32) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() <= tol)
    }

    const RED: [i32; 3] = [220, 30, 30];
    const GREEN: [i32; 3] = [30, 200, 30];
    const BLUE: [i32; 3] = [30, 30, 220];
    const YELLOW: [i32; 3] = [240, 240, 40];

    fn check_quadrants(d: &Decoded, tol: i32) {
        let (w, h) = (d.w, d.h);
        assert!(near(px(d, w / 4, h / 4), RED, tol), "red {:?}", px(d, w / 4, h / 4));
        assert!(near(px(d, w * 3 / 4, h / 4), GREEN, tol), "green {:?}", px(d, w * 3 / 4, h / 4));
        assert!(near(px(d, w / 4, h * 3 / 4), BLUE, tol), "blue {:?}", px(d, w / 4, h * 3 / 4));
        assert!(near(px(d, w * 3 / 4, h * 3 / 4), YELLOW, tol), "yellow {:?}", px(d, w * 3 / 4, h * 3 / 4));
    }

    #[test]
    fn decodes_all_samplings_full_size() {
        for f in ["quad420.jpg", "quad444.jpg", "quad422.jpg", "quad_rst.jpg", "quad_big.jpg"] {
            let d = decode(&load(f), 0).unwrap_or_else(|e| panic!("{f}: {e}"));
            assert!(d.w >= 160, "{f}");
            check_quadrants(&d, 24);
        }
    }

    #[test]
    fn odd_size_and_gray() {
        let d = decode(&load("quad_odd.jpg"), 0).unwrap();
        assert_eq!((d.w, d.h), (161, 97));
        check_quadrants(&d, 28);
        let g = decode(&load("quad_gray.jpg"), 0).unwrap();
        assert_eq!((g.w, g.h), (160, 120));
        let p = px(&g, 40, 30);
        assert!(p[0] == p[1] && p[1] == p[2] && (p[0] - 80).abs() < 20, "{p:?}");
    }

    #[test]
    fn scaled_decode_picks_reduced_idct() {
        let big = load("quad_big.jpg"); // 480×360
        let d = decode(&big, 40).unwrap(); // 360/8=45 ≥ 40 → 1/8
        assert_eq!((d.w, d.h), (60, 45));
        check_quadrants(&d, 24);
        let d = decode(&big, 100).unwrap(); // 360/4=90 <100, 360/2=180 ≥ 100 → 1/2? нет: 1/4=90<100 → 1/2
        assert_eq!((d.w, d.h), (240, 180));
        check_quadrants(&d, 24);
        let d = decode(&big, 85).unwrap();
        assert_eq!((d.w, d.h), (120, 90));
        check_quadrants(&d, 24);
    }

    #[test]
    fn exif_orientation_rotates() {
        let d = decode(&load("quad_o6.jpg"), 0).unwrap();
        assert_eq!((d.w, d.h), (120, 160)); // повернуто на 90° по часовой
        // красный (слева сверху) после поворота по часовой оказывается справа сверху
        let (w, h) = (d.w, d.h);
        assert!(near(px(&d, w * 3 / 4, h / 4), RED, 24));
        assert!(near(px(&d, w / 4, h / 4), BLUE, 24));
    }

    #[test]
    fn dimensions_without_decoding_and_errors() {
        assert_eq!(dimensions(&load("quad_big.jpg")), Some((480, 360)));
        assert!(decode(&load("quad_prog.jpg"), 0).is_err());
        assert!(decode(b"not a jpeg at all", 0).is_err());
        let mut cut = load("quad420.jpg");
        cut.truncate(cut.len() / 2);
        // обрезанный файл не должен паниковать: либо Ok (частично), либо Err
        let _ = decode(&cut, 0);
        for len in [0usize, 1, 2, 10, 100, 300] {
            let mut c = load("quad420.jpg");
            c.truncate(len);
            let _ = decode(&c, 0);
        }
    }
}
