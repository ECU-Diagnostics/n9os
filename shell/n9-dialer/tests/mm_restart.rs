//! Исчезнувший звонок и перезапуск ModemManager на частном dbus-daemon. Номера вымышленные.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use n9_dialer::call::MmState;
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

#[test]
fn vanished_call_is_skipped_and_mm_restart_is_detected() {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap_or_else(|e| panic!("нет dbus-daemon: {e}"));
    let stdout = child.stdout.take().expect("stdout dbus-daemon");
    let _daemon = Daemon(Some(child));
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("адрес dbus-daemon");
    let addr = line.trim().to_string();
    unsafe {
        std::env::set_var("N9_MM_MOCK_OK", "1");
    }

    let mock = mm_mock::spawn(&addr).unwrap_or_else(|e| panic!("мок: {e}"));
    let modem = Modem::connect_address(&addr).unwrap_or_else(|e| panic!("модем: {e}"));
    let keep = mock.incoming("+996555010301").expect("incoming");
    let gone = mock.incoming("+996555010302").expect("incoming 2");
    assert_eq!(modem.list_calls().expect("два звонка").len(), 2);

    // Второй звонок исчез между ListCalls и чтением свойств: остальной снимок цел.
    mock.vanish(&gone).expect("vanish");
    let calls = modem
        .list_calls()
        .unwrap_or_else(|e| panic!("исчезнувший звонок не должен ронять снимок: {e}"));
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, keep);
    assert_eq!(calls[0].state, MmState::RingingIn);

    // ModemManager ушёл: старый клиент получает ошибку (демон по ней переподключается).
    mock.shutdown();
    assert!(modem.list_calls().is_err(), "без ModemManager список звонков должен падать");

    // Вернулся: новое соединение видит модем и пустой список.
    let mock2 = mm_mock::spawn(&addr).unwrap_or_else(|e| panic!("мок 2: {e}"));
    let modem2 = Modem::connect_address(&addr).unwrap_or_else(|e| panic!("модем 2: {e}"));
    assert!(modem2.list_calls().expect("после перезапуска").is_empty());
    mock2.shutdown();
}
