// Демон будильников: один timerfd на ближайшее событие, ноль работы в простое.
use crate::model::*;
use std::os::fd::RawFd;

const TFD_TIMER_ABSTIME: i32 = 1;
const TFD_TIMER_CANCEL_ON_SET: i32 = 2;
const GRACE: i64 = 120;

fn arm(fd: RawFd, t: Option<i64>) {
    let its = libc::itimerspec {
        it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: libc::timespec { tv_sec: t.unwrap_or(0) as libc::time_t, tv_nsec: 0 },
    };
    unsafe { libc::timerfd_settime(fd, TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET, &its, std::ptr::null_mut()) };
}

/// Один короткий импульс. Нет файла или ошибка записи — одна строка в stderr, без повторов и без сна.
fn pulse_paths(duration: &std::path::Path, brightness: &std::path::Path) -> Result<(), ()> {
    let has_d = duration.is_file();
    let has_b = brightness.is_file();
    if !has_d && !has_b {
        return Err(());
    }
    let mut failed = false;
    if has_d && std::fs::write(duration, "80").is_err() {
        failed = true;
    }
    if has_b && std::fs::write(brightness, "80").is_err() {
        failed = true;
    }
    if failed { Err(()) } else { Ok(()) }
}

fn pulse_vibrator() {
    let dur = std::path::Path::new("/sys/class/leds/vibrator/duration");
    let br = std::path::Path::new("/sys/class/leds/vibrator/brightness");
    // запись синхронная и короткая: timerfd не ждём, цикл не крутим
    if pulse_paths(dur, br).is_err() {
        eprintln!("n9-clock: вибрация недоступна или запись не удалась (/sys/class/leds/vibrator)");
    }
}

fn spawn_ring(arg: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--ring").arg(arg).spawn().map(|mut c| {
            // не оставляем зомби: ждём в отдельном потоке (спит в wait, CPU не тратит)
            std::thread::spawn(move || {
                let _ = c.wait();
            });
        });
    }
}

pub fn run() {
    let mut wake = true;
    let mut tfd = unsafe { libc::timerfd_create(libc::CLOCK_REALTIME_ALARM, libc::TFD_CLOEXEC) };
    if tfd < 0 {
        wake = false;
        tfd = unsafe { libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_CLOEXEC) };
        eprintln!("n9-clock: нет CAP_WAKE_ALARM — свой таймер CLOCK_REALTIME; из сна будит n9-wakerd (org.n9.WakeAlarm1)");
    }
    if tfd < 0 {
        eprintln!("n9-clock: timerfd_create не удался");
        std::process::exit(1);
    }
    // Будит из сна системный помощник n9-wakerd (ему шлём время); собственный ALARM-таймер — запасной.
    let mut waker = crate::wakeclient::WakeClient::spawn();
    let _ = std::fs::create_dir_all(config_dir());
    let ifd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    // /etc: замена ссылки localtime (смена пояса) тоже будит цикл
    let tzfd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if tzfd >= 0 {
        let etc = std::ffi::CString::new("/etc").unwrap();
        unsafe { libc::inotify_add_watch(tzfd, etc.as_ptr(), libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE) };
    }
    if ifd >= 0 {
        let dir = std::ffi::CString::new(config_dir().to_string_lossy().as_bytes()).unwrap();
        unsafe { libc::inotify_add_watch(ifd, dir.as_ptr(), libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_DELETE) };
    }
    eprintln!("n9-clock daemon: старт, свой ALARM-таймер: {}; пробуждение через n9-wakerd", if wake { "да" } else { "нет" });
    // Отметка последней проверки переживает перезагрузку: будильник, чей срок прошёл
    // за время загрузки (в пределах GRACE), всё равно прозвонит.
    let mut last = start_last(read_last(), now_secs(), GRACE);
    // Конец таймера, уже стоящий на timerfd. GUI обнуляет файл в момент нуля — на секунду раньше нас.
    let mut armed_ms: i64 = 0;
    loop {
        // Часовой пояс сменили (timedatectl, /etc/localtime): glibc сам файл не перечитывает.
        unsafe { tzset() };
        let mut alarms = load_alarms();
        let mut snoozes = load_snoozes();
        let loaded = load_timer();
        let now_ms = now_ms();
        let now = now_ms / 1000;
        let mut timer = loaded.clone();
        let end = resolve_timer_end(&loaded, armed_ms, now_ms, GRACE);
        let synthesized = loaded.end_ms == 0 && end > 0;
        if loaded.end_ms > 0 {
            armed_ms = loaded.end_ms;
        } else if synthesized {
            timer.end_ms = end;
        } else {
            armed_ms = 0;
        }
        let (due, nl) = advance(&alarms, &snoozes, &timer, last, now, GRACE);
        last = nl;
        write_last(last);
        let mut timer_hit = false;
        if !due.is_empty() {
            for ev in &due {
                match ev.src {
                    Src::Alarm(id) | Src::Snooze(id) => {
                        let vibrate = alarms.iter().find(|a| a.id == id).map(|a| a.vibrate).unwrap_or(false);
                        if let Src::Snooze(_) = ev.src {
                            snoozes.retain(|s| s.id != id);
                        }
                        if let Some(a) = alarms.iter_mut().find(|a| a.id == id) {
                            // Однократный (days == 0) гасим только здесь: advance срок не выключает.
                            if a.days == 0 && matches!(ev.src, Src::Alarm(_)) {
                                a.enabled = false;
                            }
                        }
                        if vibrate {
                            pulse_vibrator();
                        }
                        spawn_ring(&format!("alarm:{id}"));
                    }
                    Src::Timer => {
                        timer_hit = true;
                        armed_ms = 0;
                        timer.end_ms = 0;
                        timer.left_ms = 0;
                        spawn_ring("timer");
                    }
                }
            }
            save_alarms(&alarms);
            save_snoozes(&snoozes);
            if timer_hit {
                save_timer(&timer);
            } else if !synthesized {
                save_timer(&loaded);
            }
            // состояние изменилось — перечитать и пересчитать (inotify тоже разбудит)
            let _ = drain(ifd);
        }
        // Срок уже позади и в этот проход не звонил — не воскрешать, когда GUI сотрёт файл.
        if !timer_hit {
            let tracked = if synthesized { end } else { loaded.end_ms };
            if tracked > 0 && (tracked + 999) / 1000 <= now {
                armed_ms = 0;
            }
        }
        let next_t = next_event(&alarms, &snoozes, &timer, last).map(|e| e.t);
        arm(tfd, next_t);
        waker.update(crate::wakeclient::wake_ms(next_t, now_secs()));
        // ждём таймер или изменение файлов
        let mut fds = [
            libc::pollfd { fd: tfd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: ifd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: tzfd, events: libc::POLLIN, revents: 0 },
        ];
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 3, -1) };
        if r < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        if fds[0].revents != 0 {
            let mut b = [0u8; 8];
            // ECANCELED — часы переведены: пересчитаем (last не двигаем вперёд — advance учтёт)
            unsafe { libc::read(tfd, b.as_mut_ptr() as *mut _, 8) };
        }
        if fds[1].revents != 0 {
            let _ = drain(ifd);
        }
        if fds[2].revents != 0 {
            let _ = drain(tzfd);
        }
    }
}

extern "C" {
    fn tzset();
}

fn last_path() -> std::path::PathBuf {
    config_dir().join("daemon-last")
}
fn read_last() -> Option<i64> {
    std::fs::read_to_string(last_path()).ok()?.trim().parse().ok()
}
fn write_last(t: i64) {
    if read_last() == Some(t) {
        return;
    }
    let tmp = config_dir().join("daemon-last.tmp");
    if std::fs::write(&tmp, t.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, last_path());
    }
}

/// С какого момента проверять срабатывания при старте демона.
/// Сохранённая отметка (после перезагрузки) не старее `grace` секунд назад; из будущего
/// (часы переведены назад) или отсутствующая — сейчас.
pub fn start_last(saved: Option<i64>, now: i64, grace: i64) -> i64 {
    match saved {
        Some(s) if s <= now => s.max(now - grace),
        _ => now,
    }
}

/// Какой end_ms брать в этот проход.
/// Файл с концом — как есть. Файл обнулён, но этот конец уже был на timerfd и истёк
/// не раньше grace секунд назад — вернуть его (GUI пишет 0 ровно в момент нуля).
/// Пауза (left_ms > 0) и сброс до срока — 0.
fn resolve_timer_end(file: &TimerFile, armed_ms: i64, now_ms: i64, grace_s: i64) -> i64 {
    if file.end_ms > 0 {
        return file.end_ms;
    }
    if file.left_ms > 0 || armed_ms <= 0 || now_ms < armed_ms {
        return 0;
    }
    if now_ms - armed_ms <= grace_s.saturating_mul(1000) { armed_ms } else { 0 }
}

fn drain(ifd: RawFd) -> usize {
    if ifd < 0 {
        return 0;
    }
    let mut buf = [0u8; 4096];
    let mut total = 0;
    loop {
        let mut p = libc::pollfd { fd: ifd, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, 0) } <= 0 {
            break;
        }
        let n = unsafe { libc::read(ifd, buf.as_mut_ptr() as *mut _, buf.len()) };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::{resolve_timer_end, start_last};
    use crate::model::TimerFile;

    #[test]
    fn start_last_rules() {
        assert_eq!(start_last(None, 1000, 120), 1000);
        assert_eq!(start_last(Some(950), 1000, 120), 950);
        assert_eq!(start_last(Some(100), 1000, 120), 880);
        assert_eq!(start_last(Some(5000), 1000, 120), 1000);
    }

    #[test]
    fn cleared_at_zero_still_rings_within_grace() {
        let armed = 1_000_400;
        let cleared = TimerFile { total: 10, end_ms: 0, left_ms: 0 };
        assert_eq!(resolve_timer_end(&cleared, armed, armed + 500, 120), armed);
        // сброс раньше срока — не звонить
        assert_eq!(resolve_timer_end(&cleared, armed, armed - 1, 120), 0);
        // пауза
        let paused = TimerFile { total: 10, end_ms: 0, left_ms: 5_000 };
        assert_eq!(resolve_timer_end(&paused, armed, armed + 500, 120), 0);
        // старше grace
        assert_eq!(resolve_timer_end(&cleared, armed, armed + 121_000, 120), 0);
        // файл ещё идёт — берём его, а не память
        let run = TimerFile { total: 10, end_ms: armed + 60_000, left_ms: 0 };
        assert_eq!(resolve_timer_end(&run, armed, armed, 120), armed + 60_000);
        // демон только что стартовал, помнить нечего
        assert_eq!(resolve_timer_end(&cleared, 0, armed, 120), 0);
    }

    #[test]
    fn pulse_writes_existing_once_and_errs_without_file() {
        let dir = std::env::temp_dir().join(format!("n9-clock-vib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("nope");
        assert!(super::pulse_paths(&missing, &dir.join("also-nope")).is_err());
        let dur = dir.join("duration");
        std::fs::write(&dur, "0").unwrap();
        assert!(super::pulse_paths(&dur, &missing).is_ok());
        assert_eq!(std::fs::read_to_string(&dur).unwrap(), "80");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
