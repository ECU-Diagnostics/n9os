//! Заглушка busctl для ModemManager. FAKE_BUSCTL_MODE: none (ModemManager нет), idle (модем без звонков),
//! call (звонок, состояние FAKE_BUSCTL_STATE, по умолчанию 4), ended (звонок в состоянии 7), err (прочая ошибка).
use std::io::Write;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(p) = std::env::var("FAKE_BUSCTL_LOG") {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
        writeln!(f, "{}", a.join(" ")).unwrap();
    }
    // FAKE_BUSCTL_MODE_FILE — режим читается из файла при каждом вызове (звонок «заканчивается» посреди теста).
    let mode = match std::env::var("FAKE_BUSCTL_MODE_FILE") {
        Ok(p) => std::fs::read_to_string(p).unwrap_or_default().trim().to_string(),
        Err(_) => std::env::var("FAKE_BUSCTL_MODE").unwrap_or_else(|_| "idle".into()),
    };
    let has = |s: &str| a.iter().any(|x| x == s);
    let fail = |m: &str| -> ! {
        eprintln!("{m}");
        std::process::exit(1)
    };
    match mode.as_str() {
        "none" => fail("The name org.freedesktop.ModemManager1 is not provided by any .service files"),
        "err" => fail("Failed to connect to bus: Connection refused"),
        _ => {}
    }
    if has("tree") {
        println!("/org/freedesktop/ModemManager1\n/org/freedesktop/ModemManager1/Modem\n/org/freedesktop/ModemManager1/Modem/0");
    } else if has("Calls") {
        if mode == "idle" {
            println!("ao 0");
        } else {
            println!("ao 1 \"/org/freedesktop/ModemManager1/Call/3\"");
        }
    } else if has("State") {
        let st = if mode == "ended" { "7".into() } else { std::env::var("FAKE_BUSCTL_STATE").unwrap_or_else(|_| "4".into()) };
        println!("i {st}");
    }
}
