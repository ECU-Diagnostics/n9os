//! n9-bench: тест-стенд CPU vs GPU для n9-gfx/n9-gpu.
//!
//!   n9-bench list
//!   n9-bench render <сцена> <out.png> [N]   рендер сцены через n9-gfx (бэкенд по N9_GPU), печатает RESULT-строку
//!   n9-bench diff <a.png> <b.png> [diff.png]  пиксельный diff (ΔE), метрики
//!   n9-bench run [outdir] [N]                  все сцены: N9_GPU=0 и N9_GPU=1 в отдельных процессах, таблица
//!   n9-bench slide full|damage                 30 кадров «панель едет»: TSV frame_ms, pixels, scene
//!   n9-bench soak [N]                          N раз shade+home на CPU, без GPU; по умолчанию 1000
//!   n9-bench idle [secs]                       сон без кадров; по умолчанию 60
//!
//! `render`/`run` реально рисуют: N9_GPU=1 — GPU n9-gfx, N9_GPU=0 — CPU.
//! `slide` GPU не трогает: только площадь damage и CPU-заглушка (см. scenes.rs).
//! `soak` GPU не трогает: CPU-холст n9-gfx, `N9_GPU` не ставится, GL нет.
//! `idle` ничего не рисует.
//!
//! Окружение для GPU-прогона на ПК без видеокарты:
//!   LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe EGL_PLATFORM=surfaceless
mod scenes;

use std::process::Command;
use tiny_skia::Pixmap;

fn status_kb(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok())))
        .unwrap_or(0)
}

fn srgb_lin(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
fn lab(p: &[u8]) -> [f32; 3] {
    // композиция на чёрном (кадры opaque); sRGB -> XYZ(D65) -> Lab
    let (r, g, b) = (srgb_lin(p[0]), srgb_lin(p[1]), srgb_lin(p[2]));
    let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
    let f = |t: f32| if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

#[derive(Debug, Default)]
struct Diff {
    mean_de: f64,
    p99_de: f32,
    max_de: f32,
    pct_gt2: f64,
    pct_gt10: f64,
    max_ch: u8,
    w: u32,
    h: u32,
}

fn diff(a: &Pixmap, b: &Pixmap, out: Option<&str>) -> Result<Diff, String> {
    if (a.width(), a.height()) != (b.width(), b.height()) {
        return Err(format!("размеры различаются: {}x{} vs {}x{}", a.width(), a.height(), b.width(), b.height()));
    }
    let n = (a.width() * a.height()) as usize;
    let mut hist = vec![0u32; 1024]; // ΔE в 0.1-шагах до 102.4
    let (mut sum, mut mx, mut c2, mut c10, mut mch) = (0f64, 0f32, 0usize, 0usize, 0u8);
    let mut heat = Pixmap::new(a.width(), a.height()).ok_or("pixmap")?;
    let hd = heat.data_mut();
    for i in 0..n {
        let (pa, pb) = (&a.data()[i * 4..i * 4 + 4], &b.data()[i * 4..i * 4 + 4]);
        let same = pa == pb;
        let (la, lb) = if same { ([0.0; 3], [0.0; 3]) } else { (lab(pa), lab(pb)) };
        let de = ((la[0] - lb[0]).powi(2) + (la[1] - lb[1]).powi(2) + (la[2] - lb[2]).powi(2)).sqrt();
        for k in 0..4 {
            mch = mch.max(pa[k].abs_diff(pb[k]));
        }
        sum += de as f64;
        mx = mx.max(de);
        if de > 2.0 { c2 += 1 }
        if de > 10.0 { c10 += 1 }
        hist[((de * 10.0) as usize).min(1023)] += 1;
        // тепловая карта: фон — тусклая копия эталона, разница — красный..жёлтый
        let v = (de * 12.0).min(255.0) as u8;
        if de < 0.5 {
            for k in 0..3 { hd[i * 4 + k] = pa[k] / 5 }
        } else {
            hd[i * 4] = 255;
            hd[i * 4 + 1] = v;
            hd[i * 4 + 2] = 0;
        }
        hd[i * 4 + 3] = 255;
    }
    let mut acc = 0usize;
    let mut p99 = 0f32;
    for (k, c) in hist.iter().enumerate() {
        acc += *c as usize;
        if acc as f64 >= n as f64 * 0.99 { p99 = k as f32 / 10.0; break }
    }
    if let Some(o) = out {
        heat.save_png(o).map_err(|e| e.to_string())?;
    }
    Ok(Diff { mean_de: sum / n as f64, p99_de: p99, max_de: mx, pct_gt2: 100.0 * c2 as f64 / n as f64, pct_gt10: 100.0 * c10 as f64 / n as f64, max_ch: mch, w: a.width(), h: a.height() })
}

fn parse_bench(stderr: &str) -> (f64, String) {
    let mut ms = 0.0;
    let mut backend = String::new();
    for l in stderr.lines() {
        if let Some(r) = l.strip_prefix("bench: ") {
            ms = r.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
        }
        if let Some(r) = l.strip_prefix("n9-gfx backend: ") {
            backend = r.trim().to_string();
        }
    }
    (ms, backend)
}

fn cmd_render(scene: &str, out: &str, n: &str) -> Result<(), String> {
    let app = scenes::make(scene).ok_or_else(|| format!("нет сцены {scene}"))?;
    std::env::set_var("N9_BENCH", n);
    std::env::remove_var("N9_EVENTS");
    n9_gfx::dump::dump_env(app, out)?;
    println!("RESULT scene={scene} rss_kb={} hwm_kb={}", status_kb("VmRSS"), status_kb("VmHWM"));
    Ok(())
}

struct Run { ms: f64, rss: u64, hwm: u64, backend: String }

fn spawn_render(exe: &std::path::Path, scene: &str, out: &str, n: &str, gpu: &str) -> Result<Run, String> {
    let o = Command::new(exe).args(["render", scene, out, n]).env("N9_GPU", gpu).output().map_err(|e| e.to_string())?;
    let (err, so) = (String::from_utf8_lossy(&o.stderr).to_string(), String::from_utf8_lossy(&o.stdout).to_string());
    if !o.status.success() {
        return Err(format!("render {scene} N9_GPU={gpu} упал: {}", err.lines().last().unwrap_or("")));
    }
    let (ms, backend) = parse_bench(&err);
    let kv = |k: &str| so.split_whitespace().find_map(|t| t.strip_prefix(k)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    Ok(Run { ms, rss: kv("rss_kb="), hwm: kv("hwm_kb="), backend })
}

fn cmd_run(dir: &str, n: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let only = std::env::var("N9_ONLY").ok();
    let mut md = String::from("| сцена | CPU мс | GPU мс | CPU RSS МБ | GPU RSS МБ | бэкенд GPU-прогона | ΔE средн | ΔE p99 | ΔE max | px ΔE>2 % | px ΔE>10 % |\n|---|---|---|---|---|---|---|---|---|---|---|\n");
    for s in scenes::NAMES {
        if only.as_deref().map(|o| !o.split(',').any(|x| x == *s)).unwrap_or(false) { continue }
        let (pc, pg, pd) = (format!("{dir}/{s}-cpu.png"), format!("{dir}/{s}-gpu.png"), format!("{dir}/{s}-diff.png"));
        let c = spawn_render(&exe, s, &pc, n, "0");
        let g = spawn_render(&exe, s, &pg, n, "1");
        match (c, g) {
            (Ok(c), Ok(g)) => {
                let d = match (Pixmap::load_png(&pc), Pixmap::load_png(&pg)) {
                    (Ok(a), Ok(b)) => diff(&a, &b, Some(&pd)),
                    _ => Err("png не читается".into()),
                };
                match d {
                    Ok(d) => md += &format!("| {s} | {:.2} | {:.2} | {:.1} | {:.1} | {} | {:.3} | {:.1} | {:.1} | {:.3} | {:.3} |\n", c.ms, g.ms, c.hwm as f64 / 1024.0, g.hwm as f64 / 1024.0, if g.backend.is_empty() { "?" } else { &g.backend }, d.mean_de, d.p99_de, d.max_de, d.pct_gt2, d.pct_gt10),
                    Err(e) => md += &format!("| {s} | {:.2} | {:.2} | {:.1} | {:.1} | - | ОШИБКА diff: {e} |||||\n", c.ms, g.ms, c.hwm as f64 / 1024.0, g.hwm as f64 / 1024.0),
                }
            }
            (c, g) => md += &format!("| {s} | ОШИБКА: cpu={:?} gpu={:?} |||||||||\n", c.err(), g.err()),
        }
    }
    std::fs::write(format!("{dir}/table.md"), &md).map_err(|e| e.to_string())?;
    print!("{md}");
    Ok(())
}

/// 64 МБ после прогрева. Ровно 65536 ещё проходит.
const SOAK_RSS_DELTA_MAX_KB: i64 = 65536;
/// Сон не должен жечь CPU. Ровно 500 ещё проходит.
const IDLE_CPU_MAX_MS: u64 = 500;

fn cmd_soak(n: Option<&str>) -> Result<(), String> {
    let n = match n {
        Some(s) => s.parse::<usize>().map_err(|_| format!("soak: N — целое, получено «{s}»"))?,
        None => 1000,
    };
    let s = scenes::soak(n)?;
    println!("SOAK n={} rss_kb={} hwm_kb={} rss_delta_kb={} cpu_ms={}", s.n, s.rss_kb, s.hwm_kb, s.rss_delta_kb, s.cpu_ms);
    if s.rss_delta_kb > SOAK_RSS_DELTA_MAX_KB {
        Err(format!("soak: rss_delta_kb={} > {SOAK_RSS_DELTA_MAX_KB}", s.rss_delta_kb))
    } else {
        Ok(())
    }
}

fn cmd_idle(secs: Option<&str>) -> Result<(), String> {
    let secs = match secs {
        Some(s) => s.parse::<u64>().map_err(|_| format!("idle: secs — целое, получено «{s}»"))?,
        None => 60,
    };
    let t0 = scenes::self_cpu_ticks();
    std::thread::sleep(std::time::Duration::from_secs(secs));
    let cpu = scenes::ticks_to_ms(scenes::self_cpu_ticks().saturating_sub(t0));
    println!("IDLE secs={secs} cpu_ms={cpu} rss_kb={}", status_kb("VmRSS"));
    if cpu > IDLE_CPU_MAX_MS {
        Err(format!("idle: cpu_ms={cpu} > {IDLE_CPU_MAX_MS}"))
    } else {
        Ok(())
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = match a.get(1).map(|s| s.as_str()) {
        Some("list") => { for s in scenes::NAMES { println!("{s}") } Ok(()) }
        Some("render") if a.len() >= 4 => cmd_render(&a[2], &a[3], a.get(4).map(|s| s.as_str()).unwrap_or("20")),
        Some("diff") if a.len() >= 4 => (|| {
            let (x, y) = (Pixmap::load_png(&a[2]).map_err(|e| e.to_string())?, Pixmap::load_png(&a[3]).map_err(|e| e.to_string())?);
            let d = diff(&x, &y, a.get(4).map(|s| s.as_str()))?;
            println!("{d:#?}");
            Ok(())
        })(),
        Some("run") => cmd_run(a.get(2).map(|s| s.as_str()).unwrap_or("out"), a.get(3).map(|s| s.as_str()).unwrap_or("20")),
        Some("slide") => match a.get(2).and_then(|s| scenes::parse_slide_mode(s)) {
            Some(mode) => {
                scenes::run_slide(mode);
                Ok(())
            }
            None => Err("slide: режим full (весь буфер) или damage (полоса сдвига)".into()),
        },
        Some("soak") => cmd_soak(a.get(2).map(|s| s.as_str())),
        Some("idle") => cmd_idle(a.get(2).map(|s| s.as_str())),
        _ => Err("использование: n9-bench list | render <сцена> <out.png> [N] | diff a b [out] | run [dir] [N] | slide full|damage | soak [N] | idle [secs]".into()),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
