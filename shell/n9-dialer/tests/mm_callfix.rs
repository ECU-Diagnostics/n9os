//! DeleteCall после сбоя Start и поток n9-mm-watch на частном dbus-daemon. Номера вымышленные.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use n9_dialer::mm::Modem;
use n9_dialer::mm_mock;

struct Daemon(Option<Child>);

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn private_bus() -> (Daemon, String) {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap_or_else(|e| panic!("нет dbus-daemon: {e}"));
    let stdout = child.stdout.take().expect("stdout dbus-daemon");
    let daemon = Daemon(Some(child));
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).expect("адрес dbus-daemon");
    unsafe {
        std::env::set_var("N9_MM_MOCK_OK", "1");
    }
    (daemon, line.trim().to_string())
}

fn watch_threads() -> usize {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else { return 0 };
    dir.filter_map(|e| e.ok())
        .filter(|e| {
            std::fs::read_to_string(e.path().join("comm"))
                .map(|c| c.trim() == "n9-mm-watch")
                .unwrap_or(false)
        })
        .count()
}

#[test]
fn failed_start_deletes_created_call_and_watch_threads_do_not_pile_up() {
    let (_d, addr) = private_bus();
    let mock = mm_mock::spawn(&addr).unwrap_or_else(|e| panic!("мок: {e}"));

    // Start прошёл: звонок остаётся.
    let modem = Modem::connect_address(&addr).expect("модем");
    let ok = modem.place_call("0555010101").expect("place_call");
    assert_eq!(modem.list_calls().expect("список").len(), 1);

    // Start не прошёл: ошибка наружу, созданный звонок удалён.
    mock.set_fail_start(true).expect("fail_start");
    let err = modem.place_call("0555010102").expect_err("Start должен упасть");
    assert!(err.contains("Start"), "ошибка Start: {err}");
    let left = modem.list_calls().expect("список после сбоя");
    assert_eq!(left.len(), 1, "лишний звонок после сбоя Start не удалён");
    assert_eq!(left[0].path, ok);
    mock.set_fail_start(false).expect("fail_start off");
    drop(modem);

    // Переподключения не копят потоки n9-mm-watch.
    let base = watch_threads();
    for _ in 0..8 {
        let m = Modem::connect_address(&addr).expect("переподключение");
        assert!(m.list_calls().is_ok());
        drop(m);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while watch_threads() > base && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        watch_threads() <= base,
        "потоки n9-mm-watch копятся: было {base}, стало {}",
        watch_threads()
    );
    mock.shutdown();
}
