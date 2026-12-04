//! Тестовая заглушка systemctl: дописывает аргументы в $FAKE_SYSTEMCTL_LOG.
//!
//! FAKE_SYSTEMCTL_APP_UP — автозапуски app-org.kde.* активны (по умолчанию нет).
//! FAKE_SYSTEMCTL_LIST — файл с выводом `list-units`.
//! FAKE_SYSTEMCTL_RC — код выхода всех команд (как раньше), если задан.
//! FAKE_SYSTEMCTL_DOWN — юниты через запятую: `is-active` для них возвращает 3.
//! FAKE_SYSTEMCTL_DOWN_BUDGET — файл «юнит N»: первые N проверок `is-active`
//! этого юнита возвращают 3, счётчик уменьшается. Прочие команды всегда 0.
use std::io::Write;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(p) = std::env::var("FAKE_SYSTEMCTL_LOG") {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
        writeln!(f, "{}", a.join(" ")).unwrap();
    }
    if let Ok(rc) = std::env::var("FAKE_SYSTEMCTL_RC") {
        std::process::exit(rc.parse().unwrap_or(0));
    }
    // FAKE_SYSTEMCTL_LIST — файл с выводом `list-units`.
    if a.iter().any(|s| s == "list-units") {
        if let Ok(p) = std::env::var("FAKE_SYSTEMCTL_LIST") {
            print!("{}", std::fs::read_to_string(p).unwrap_or_default());
        }
        return;
    }
    if let Some(unit) = is_active_unit(&a) {
        // Реалистичный дефолт: Plasma-автозапуски KDE-демонов не живы (FAKE_SYSTEMCTL_APP_UP=1 — живы).
        let app_down = unit.starts_with("app-org.kde.") && std::env::var_os("FAKE_SYSTEMCTL_APP_UP").is_none();
        if app_down || always_down(unit) || budget_down(unit) || activating(unit) {
            std::process::exit(3);
        }
    }
    // FAKE_SYSTEMCTL_FRESH=1 — `show -p NeedDaemonReload U...`: все юниты loaded и без изменений на диске.
    // FAKE_SYSTEMCTL_STALE — то же, но юнит с этим именем NeedDaemonReload=yes.
    if a.iter().any(|s| s == "NeedDaemonReload") && std::env::var_os("FAKE_SYSTEMCTL_FRESH").is_some() {
        let stale = std::env::var("FAKE_SYSTEMCTL_STALE").unwrap_or_default();
        for u in a.iter().filter(|s| s.ends_with(".service") || s.ends_with(".target")) {
            let need = if !stale.is_empty() && *u == stale { "yes" } else { "no" };
            println!("LoadState=loaded\nNeedDaemonReload={need}\n");
        }
        return;
    }
    // FAKE_SYSTEMCTL_ACTIVATING — юниты через запятую: is-active 3, show — ActiveState=activating.
    if a.iter().any(|s| s == "show") {
        if let Some(unit) = a.last() {
            if activating(unit) {
                println!("ActiveState=activating");
            }
        }
    }
    // Держим restart, чтобы тест успел прислать SIGTERM, пока сессия в проверке.
    if a.iter().any(|s| s == "restart") {
        hold_restart();
    }
}

fn is_active_unit(args: &[String]) -> Option<&str> {
    if !args.iter().any(|s| s == "is-active") {
        return None;
    }
    args.iter().rev().find(|s| !s.starts_with('-')).map(String::as_str)
}

fn activating(unit: &str) -> bool {
    std::env::var("FAKE_SYSTEMCTL_ACTIVATING")
        .map(|list| list.split(',').any(|u| u.trim() == unit))
        .unwrap_or(false)
}

fn always_down(unit: &str) -> bool {
    std::env::var("FAKE_SYSTEMCTL_DOWN")
        .map(|list| list.split(',').any(|u| u.trim() == unit))
        .unwrap_or(false)
}

fn budget_down(unit: &str) -> bool {
    let Ok(path) = std::env::var("FAKE_SYSTEMCTL_DOWN_BUDGET") else {
        return false;
    };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut fail = false;
    let mut out = String::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(name), Some(n)) = (it.next(), it.next()) else {
            continue;
        };
        let Ok(n) = n.parse::<u32>() else {
            continue;
        };
        if name == unit && n > 0 && !fail {
            fail = true;
            out.push_str(&format!("{name} {}\n", n - 1));
        } else {
            out.push_str(&format!("{name} {n}\n"));
        }
    }
    if std::fs::write(&path, out).is_err() {
        return false;
    }
    fail
}

fn hold_restart() {
    let Ok(path) = std::env::var("FAKE_SYSTEMCTL_HOLD_RESTART") else { return };
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(5) {
        if std::fs::read_to_string(&path).map(|s| s.trim() == "go").unwrap_or(false) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
