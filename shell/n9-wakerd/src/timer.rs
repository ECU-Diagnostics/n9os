//! timerfd на CLOCK_REALTIME_ALARM (нужен CAP_WAKE_ALARM). Ядро само ставит будильник RTC
//! перед сном (alarmtimer_suspend) по разности «ближайший срок − текущее время RTC», поэтому
//! уход RTC от системных часов (на телефоне RTC стоит в 1970) пробуждению не мешает.

use std::os::fd::RawFd;

const TFD_TIMER_ABSTIME: i32 = 1;
const TFD_TIMER_CANCEL_ON_SET: i32 = 2;

pub struct Timer {
    pub fd: RawFd,
}

pub fn timespec_ms(ms: i64) -> libc::timespec {
    libc::timespec { tv_sec: (ms.div_euclid(1000)) as libc::time_t, tv_nsec: (ms.rem_euclid(1000) * 1_000_000) as _ }
}

impl Timer {
    pub fn new(clock: libc::clockid_t) -> std::io::Result<Timer> {
        let fd = unsafe { libc::timerfd_create(clock, libc::TFD_CLOEXEC | libc::TFD_NONBLOCK) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Timer { fd })
    }

    /// Абсолютное время в мс unix; 0 — остановить.
    pub fn arm(&self, when_ms: i64) {
        let its = libc::itimerspec {
            it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: if when_ms > 0 { timespec_ms(when_ms) } else { libc::timespec { tv_sec: 0, tv_nsec: 0 } },
        };
        unsafe { libc::timerfd_settime(self.fd, TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET, &its, std::ptr::null_mut()) };
    }

    /// Прочитать срабатывание. Ok(true) — сработал, Ok(false) — нечего читать,
    /// Err(ECANCELED) — часы переведены (надо пересчитать).
    pub fn read(&self) -> std::io::Result<bool> {
        let mut b = [0u8; 8];
        let n = unsafe { libc::read(self.fd, b.as_mut_ptr() as *mut _, 8) };
        if n == 8 {
            return Ok(true);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(false);
        }
        Err(e)
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now_ms() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
    }

    fn wait(fd: RawFd, ms: i32) -> bool {
        let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, ms) > 0 }
    }

    #[test]
    fn timespec_split() {
        let t = timespec_ms(1_700_000_000_250);
        assert_eq!((t.tv_sec as i64, t.tv_nsec as i64), (1_700_000_000, 250_000_000));
    }

    #[test]
    fn fires_at_absolute_time_and_disarms() {
        let t = Timer::new(libc::CLOCK_REALTIME).unwrap();
        t.arm(now_ms() + 200);
        assert!(!wait(t.fd, 50), "рано");
        assert!(wait(t.fd, 1500), "не сработал");
        assert!(t.read().unwrap());
        assert!(!t.read().unwrap());
        t.arm(now_ms() + 100);
        t.arm(0);
        assert!(!wait(t.fd, 300), "снятый таймер сработал");
    }

    #[test]
    fn past_time_fires_immediately() {
        let t = Timer::new(libc::CLOCK_REALTIME).unwrap();
        t.arm(now_ms() - 5000);
        assert!(wait(t.fd, 500));
    }
}
