//! Микробенчмарк CPU-бэкенда: время кадра и число аллокаций на кадр (счётчик в глобальном аллокаторе).
//! Запуск: cargo test --release --test bench -- --nocapture
use n9_gfx::{icons, Canvas, Color, Gfx, Rect, TextStyle};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size(), Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
}
#[global_allocator]
static A: Counting = Counting;

fn icon_files() -> Vec<String> {
    let d = std::env::temp_dir().join(format!("n9-bench-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    (0..20)
        .map(|i| {
            let p = d.join(format!("i{i}.svg"));
            let body = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><circle cx="24" cy="24" r="20" fill="#{:02x}40a0"/></svg>"##, i * 10);
            std::fs::write(&p, body).unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect()
}

fn frame(c: &mut Canvas, names: &[String], t: u32) {
    let white = Color::rgba(255, 255, 255, 255);
    c.clear(Color::rgba(20, 20, 30, 255));
    let st = TextStyle::regular(14.0, white);
    let big = TextStyle::medium(26.0, white);
    for i in 0..30 {
        c.text(8.0, 10.0 + i as f32 * 18.0, "Привет, мир! Настройки Wi-Fi 12:34 Hello", &st);
    }
    c.text(8.0, 600.0, "12:34", &big);
    for i in 0..24 {
        c.icon(icons::names::WIFI, 20.0 + (i % 8) as f32 * 40.0, 650.0 + (i / 8) as f32 * 40.0, 24.0, white);
    }
    for (i, n) in names.iter().enumerate() {
        c.app_icon(n, 10.0 + (i % 5) as f32 * 70.0, 100.0 + (i / 5) as f32 * 70.0 + (t % 3) as f32, 56.0);
    }
    c.rrect(Rect::new(8.0, 760.0, 300.0, 40.0), 12.0, Color::rgba(60, 90, 200, 255));
}

#[test]
fn bench_cpu_frame() {
    let names = icon_files();
    let mut g = Gfx::new().unwrap();
    let (pw, ph, sc) = (1080u32, 2244u32, 2.75f32);
    let mut buf = vec![0u8; (pw * ph * 4) as usize];
    for t in 0..3 {
        let mut c = Canvas::new(&mut buf, pw, ph, sc, &mut g);
        frame(&mut c, &names, t);
    }
    let n = 40;
    let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    let t0 = Instant::now();
    for t in 0..n {
        let mut c = Canvas::new(&mut buf, pw, ph, sc, &mut g);
        frame(&mut c, &names, t);
        let _ = c.take_damage();
    }
    let dt = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
    let (a1, b1) = (ALLOCS.load(Relaxed) - a0, BYTES.load(Relaxed) - b0);
    println!("BENCH frame {:.2} ms, allocs/frame {}, bytes/frame {}", dt, a1 / n as usize, b1 / n as usize);
    assert!(dt < 200.0);
}
