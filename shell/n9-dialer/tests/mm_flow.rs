//! Сценарии ModemManager на частном dbus-daemon. Номера вымышленные.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::thread;

use n9_dialer::call::{CallSnap, Direction, MmState};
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

fn dbus_on_path() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join("dbus-daemon").is_file())
}

fn snap(modem: &Modem, path: &str) -> CallSnap {
    let calls = modem
        .list_calls()
        .unwrap_or_else(|e| panic!("list_calls: {e}"));
    calls
        .into_iter()
        .find(|c| c.path == path)
        .unwrap_or_else(|| panic!("звонка нет в списке"))
}

#[test]
fn mm_incoming_outgoing_hangup() {
    if !dbus_on_path() {
        panic!("нет dbus-daemon");
    }
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap_or_else(|e| panic!("нет dbus-daemon: {e}"));
    let stdout = child.stdout.take().expect("stdout dbus-daemon");
    let daemon = Daemon(Some(child));
    // Пайп держим до конца: иначе демон может получить SIGPIPE.
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .unwrap_or_else(|e| panic!("адрес dbus-daemon: {e}"));
    let addr = line.trim().to_string();
    if addr.is_empty() {
        panic!("пустой адрес dbus-daemon");
    }

    // set_var unsafe с Rust 1.87; до других потоков теста шины ещё нет.
    unsafe {
        std::env::set_var("N9_MM_MOCK_OK", "1");
    }

    let mock = mm_mock::spawn(&addr).unwrap_or_else(|e| panic!("мок: {e}"));
    let modem = Modem::connect_address(&addr).unwrap_or_else(|e| panic!("модем: {e}"));

    let (in_path, woke) = thread::scope(|scope| {
        let wait = scope.spawn(|| modem.wait_changed(2000));
        let path = mock
            .incoming("+996555010203")
            .unwrap_or_else(|e| panic!("incoming: {e}"));
        let woke = wait
            .join()
            .expect("поток wait_changed")
            .unwrap_or_else(|e| panic!("wait_changed: {e}"));
        (path, woke)
    });
    assert!(woke, "wait_changed не увидел сигнал");
    let call = snap(&modem, &in_path);
    assert!(matches!(call.state, MmState::RingingIn));
    assert!(matches!(call.direction, Direction::Incoming));
    assert_eq!(call.number, "+996555010203");
    modem
        .accept(&in_path)
        .unwrap_or_else(|e| panic!("accept: {e}"));
    assert!(matches!(snap(&modem, &in_path).state, MmState::Active));
    modem
        .hangup(&in_path)
        .unwrap_or_else(|e| panic!("hangup: {e}"));
    assert!(matches!(snap(&modem, &in_path).state, MmState::Terminated));

    let out_path = modem
        .create_call("+996555010204")
        .unwrap_or_else(|e| panic!("create_call: {e}"));
    modem
        .start(&out_path)
        .unwrap_or_else(|e| panic!("start: {e}"));
    let call = snap(&modem, &out_path);
    assert!(matches!(call.state, MmState::Dialing | MmState::RingingOut));
    assert!(matches!(call.direction, Direction::Outgoing));
    assert_eq!(call.number, "+996555010204");
    mock.advance(&out_path)
        .unwrap_or_else(|e| panic!("advance: {e}"));
    assert!(matches!(snap(&modem, &out_path).state, MmState::Active));
    modem
        .hangup(&out_path)
        .unwrap_or_else(|e| panic!("hangup исходящего: {e}"));
    assert!(matches!(
        snap(&modem, &out_path).state,
        MmState::Terminated
    ));

    let dropped = mock
        .incoming("+996555010205")
        .unwrap_or_else(|e| panic!("incoming сброс: {e}"));
    modem
        .hangup(&dropped)
        .unwrap_or_else(|e| panic!("сброс: {e}"));
    let call = snap(&modem, &dropped);
    assert!(matches!(call.state, MmState::Terminated));
    assert!(!matches!(call.state, MmState::Active));

    let dtmf_path = modem
        .create_call("+996555010206")
        .unwrap_or_else(|e| panic!("create dtmf: {e}"));
    mock.advance(&dtmf_path)
        .unwrap_or_else(|e| panic!("advance dtmf: {e}"));
    assert!(matches!(snap(&modem, &dtmf_path).state, MmState::Active));
    modem
        .send_dtmf(&dtmf_path, "159")
        .unwrap_or_else(|e| panic!("send_dtmf: {e}"));
    let tones = mock
        .last_dtmf(&dtmf_path)
        .unwrap_or_else(|e| panic!("last_dtmf: {e}"));
    assert_eq!(tones, "159");

    modem
        .hold_and_accept()
        .unwrap_or_else(|e| panic!("HoldAndAccept (удержать): {e}"));
    assert!(matches!(snap(&modem, &dtmf_path).state, MmState::Held));
    modem
        .hold_and_accept()
        .unwrap_or_else(|e| panic!("HoldAndAccept (снять): {e}"));
    assert!(matches!(snap(&modem, &dtmf_path).state, MmState::Active));

    // Сбросить и принять: активный завершается, ожидающий становится активным.
    let waiting = mock
        .incoming("+996555010207")
        .unwrap_or_else(|e| panic!("incoming: {e}"));
    modem
        .hangup_and_accept()
        .unwrap_or_else(|e| panic!("HangupAndAccept: {e}"));
    assert!(matches!(snap(&modem, &waiting).state, MmState::Active));
    assert!(matches!(snap(&modem, &dtmf_path).state, MmState::Terminated));

    mock.shutdown();
    drop(modem);
    drop(reader);
    drop(daemon);
}
