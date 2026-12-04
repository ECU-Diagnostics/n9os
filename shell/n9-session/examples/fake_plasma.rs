//! Тестовая «Plasma»: пишет маркер.
fn main() {
    let p = std::env::var("FAKE_PLASMA_MARK").unwrap();
    std::fs::write(p, "plasma\n").unwrap();
}
