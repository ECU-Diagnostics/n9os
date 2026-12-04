//! Замер памяти по этапам (отладочный): RSS после загрузки шрифтов, после кадра.
use n9_gfx::{Canvas, Gfx};
fn rss() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    let l = s.lines().find(|l| l.starts_with("VmRSS")).unwrap();
    l.split_whitespace().nth(1).unwrap().parse::<f64>().unwrap() / 1024.0
}
fn main() {
    println!("start        {:.1} MB", rss());
    let mut g = Gfx::new().unwrap();
    println!("Gfx::new     {:.1} MB", rss());
    let mut buf = vec![0x7fu8; 1080 * 2244 * 4];
    println!("buf 10MB     {:.1} MB", rss());
    let mut c = Canvas::new(&mut buf, 1080, 2244, 2.75, &mut g);
    let st = n9_gfx::TextStyle::regular(16.0, n9_gfx::Color::rgba(255, 255, 255, 255));
    c.text(10.0, 10.0, "Привет, мир! Hello", &st);
    println!("text         {:.1} MB", rss());
    c.icon(n9_gfx::icons::names::NETWORK_WIFI, 50.0, 50.0, 24.0, n9_gfx::Color::rgba(255, 255, 255, 255));
    println!("icon         {:.1} MB", rss());
}
