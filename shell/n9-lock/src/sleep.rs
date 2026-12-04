//! logind PrepareForSleep: при засыпании надо блокировать. Suspend отсюда не вызывается.

use zbus::blocking::{Connection, Proxy};

/// going_down == true (засыпаем) -> надо блокировать. Пробуждение (false) само не блокирует.
pub fn should_lock_on_prepare(going_down: bool) -> bool {
    going_down
}

/// Система: org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager,
/// сигнал PrepareForSleep(b start). На каждый сигнал зовёт on_edge(start).
/// Ошибка шины: подождать 10 с и повторить. Не возвращается. Suspend не вызывает.
pub fn watch_prepare_for_sleep(mut on_edge: impl FnMut(bool) + Send + 'static) {
    loop {
        if let Err(e) = prepare_loop(&mut on_edge) {
            eprintln!("n9-lock: PrepareForSleep: {e}");
        }
        std::thread::sleep(std::time::Duration::from_secs(10));
    }
}

fn prepare_loop(on_edge: &mut impl FnMut(bool)) -> zbus::Result<()> {
    let conn = Connection::system()?;
    let manager = Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    let signals = manager.receive_signal("PrepareForSleep")?;
    for msg in signals {
        match prepare_flag(&msg) {
            Some(start) => on_edge(start),
            None => eprintln!("n9-lock: PrepareForSleep: не разобрать тело сигнала"),
        }
    }
    // Поток сигналов закрылся — внешний цикл повторит через 10 с.
    Ok(())
}

fn prepare_flag(msg: &zbus::message::Message) -> Option<bool> {
    let body = msg.body();
    if let Ok(v) = body.deserialize::<bool>() {
        return Some(v);
    }
    body.deserialize::<(bool,)>().ok().map(|(v,)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_only_when_going_down() {
        assert!(should_lock_on_prepare(true));
        assert!(!should_lock_on_prepare(false));
    }
}
