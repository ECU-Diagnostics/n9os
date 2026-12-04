//! Сигнал org.n9.Power1.RingerSilence на частной шине поднимает флаг.
//! Файл `ringer` проверяется отдельно: без своей шины и без pw-cat.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use n9_dialer::ring::{Ringer, RingerMode, spawn_silence_watch_at};

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

struct Daemon(Option<Child>);

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn ringer_silence_sets_flag() {
    let _lock = env_lock();
    let path = std::env::var_os("PATH").expect("PATH");
    if !std::env::split_paths(&path).any(|d| d.join("dbus-daemon").is_file()) {
        panic!("нет dbus-daemon");
    }
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("нет dbus-daemon: {e}"));
    let stdout = child.stdout.take().expect("stdout");
    let daemon = Daemon(Some(child));
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .unwrap_or_else(|e| panic!("адрес: {e}"));
    let addr = line.trim().to_string();
    assert!(!addr.is_empty(), "пустой адрес");

    let flag = Arc::new(AtomicBool::new(false));
    let ready = spawn_silence_watch_at(flag.clone(), Some(addr.clone()));
    ready
        .recv_timeout(Duration::from_secs(2))
        .expect("подписка на RingerSilence");

    let conn = zbus::blocking::connection::Builder::address(addr.as_str())
        .expect("адрес")
        .build()
        .expect("шина");
    conn.emit_signal(None::<&str>, "/org/n9/Power", "org.n9.Power1", "RingerSilence", &())
        .expect("сигнал");

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !flag.load(Ordering::SeqCst) {
        if std::time::Instant::now() > deadline {
            panic!("RingerSilence не дошёл");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(conn);
    drop(daemon);
}

struct RingerEnv {
    dir: std::path::PathBuf,
    config: Option<std::ffi::OsString>,
    silent: Option<std::ffi::OsString>,
}

impl RingerEnv {
    fn set(dir: &std::path::Path) -> Self {
        let config = std::env::var_os("N9_CONFIG_DIR");
        let silent = std::env::var_os("N9_SILENT");
        // set_var / remove_var unsafe с Rust 1.87.
        unsafe {
            std::env::set_var("N9_CONFIG_DIR", dir);
            std::env::remove_var("N9_SILENT");
        }
        Self {
            dir: dir.to_path_buf(),
            config,
            silent,
        }
    }
}

impl Drop for RingerEnv {
    fn drop(&mut self) {
        unsafe {
            match self.config.take() {
                Some(v) => std::env::set_var("N9_CONFIG_DIR", v),
                None => std::env::remove_var("N9_CONFIG_DIR"),
            }
            match self.silent.take() {
                Some(v) => std::env::set_var("N9_SILENT", v),
                None => std::env::remove_var("N9_SILENT"),
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn ringer_file_modes() {
    let _lock = env_lock();
    let dir = std::env::temp_dir().join(format!("n9-ringer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("каталог: {e}"));
    let _env = RingerEnv::set(&dir);

    let mode = Ringer::mode();
    assert_eq!(mode, RingerMode::Ring);
    assert_eq!(Ringer::plan(mode), (true, true));
    assert!(!Ringer::is_silent());

    let path = dir.join("ringer");
    std::fs::write(&path, "vibrate\n").unwrap_or_else(|e| panic!("vibrate: {e}"));
    let mode = Ringer::mode();
    assert_eq!(mode, RingerMode::Vibrate);
    assert_eq!(Ringer::plan(mode), (false, true));
    assert!(!Ringer::is_silent());

    std::fs::write(&path, "silent").unwrap_or_else(|e| panic!("silent: {e}"));
    let mode = Ringer::mode();
    assert_eq!(mode, RingerMode::Silent);
    assert_eq!(Ringer::plan(mode), (false, false));
    assert!(Ringer::is_silent());

    std::fs::write(&path, "ring").unwrap_or_else(|e| panic!("ring: {e}"));
    unsafe {
        std::env::set_var("N9_SILENT", "1");
    }
    let mode = Ringer::mode();
    assert_eq!(mode, RingerMode::Silent);
    assert!(Ringer::is_silent());
    assert_eq!(Ringer::plan(mode), (false, false));
}
