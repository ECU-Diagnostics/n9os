//! Тестовый «композитор»: создаёт сокет wayland-test и ждёт SIGTERM. FAKE_COMP_MODE=die — выйти сразу с кодом 1.
use std::os::unix::net::UnixListener;
fn main() {
    if std::env::var("FAKE_COMP_MODE").as_deref() == Ok("die") {
        std::process::exit(1);
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let p = format!("{rt}/wayland-test");
    let _ = std::fs::remove_file(&p);
    let l = UnixListener::bind(&p).unwrap();
    std::thread::spawn(move || for _ in l.incoming() {});
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
