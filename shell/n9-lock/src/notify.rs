//! Связь демона блокировки с systemd (Type=notify) и клиентом блокировки.
//!
//! * `ready_fd` — труба «клиент -> демон»: клиент пишет байт, когда композитор ответил `locked`.
//! * `sd_notify` — датаграмма READY=1 в $NOTIFY_SOCKET (без libsystemd).
//!
//! Зачем: n9-shell.service идёт After=n9-lock.service. Пока юнит не «готов», оболочка не стартует,
//! поэтому новая сессия композитора никогда не показывает стол раньше замка.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::os::linux::net::SocketAddrExt;

/// Имя переменной с номером fd, в который клиент пишет «заблокировано».
pub const READY_FD_ENV: &str = "N9_LOCK_READY_FD";

/// Труба для пары демон/клиент: (читающий конец для демона, пишущий для клиента). Оба с CLOEXEC.
pub fn ready_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Клиент: сообщить демону «замок установлен». Нет переменной/ошибка — молча (ручной запуск).
pub fn signal_locked_from_env() {
    let Some(fd) = std::env::var(READY_FD_ENV).ok().and_then(|v| v.parse::<RawFd>().ok()) else { return };
    if fd < 3 {
        return;
    }
    let b = [1u8];
    unsafe { libc::write(fd, b.as_ptr() as *const _, 1) };
}

/// Демон: блокирующе ждёт байт (true) либо закрытие трубы (false: клиент вышел, не залочив).
pub fn wait_locked(rd: &OwnedFd) -> bool {
    let mut b = [0u8; 1];
    loop {
        let n = unsafe { libc::read(rd.as_raw_fd(), b.as_mut_ptr() as *mut _, 1) };
        if n == 1 {
            return true;
        }
        if n == 0 {
            return false;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

/// Датаграмма в сокет уведомлений. Путь с '@' в начале — абстрактный сокет.
pub fn sd_notify_to(path: &str, state: &str) -> std::io::Result<()> {
    let sock = UnixDatagram::unbound()?;
    if let Some(name) = path.strip_prefix('@') {
        let addr = SocketAddr::from_abstract_name(name.as_bytes())?;
        sock.send_to_addr(state.as_bytes(), &addr)?;
    } else {
        sock.send_to(state.as_bytes(), path)?;
    }
    Ok(())
}

/// То же по $NOTIFY_SOCKET; нет переменной (ручной запуск) — Ok без действия.
pub fn sd_notify(state: &str) {
    let Some(p) = std::env::var("NOTIFY_SOCKET").ok().filter(|s| !s.is_empty()) else { return };
    if let Err(e) = sd_notify_to(&p, state) {
        eprintln!("n9-lock: sd_notify: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_reaches_socket() {
        let dir = std::env::temp_dir().join(format!("n9-lock-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("notify.sock");
        let srv = UnixDatagram::bind(&p).unwrap();
        sd_notify_to(p.to_str().unwrap(), "READY=1\nSTATUS=заблокировано").unwrap();
        let mut buf = [0u8; 128];
        let n = srv.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], "READY=1\nSTATUS=заблокировано".as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pipe_byte_means_locked_eof_means_not() {
        let (rd, wr) = ready_pipe().unwrap();
        let b = [1u8];
        assert_eq!(unsafe { libc::write(wr.as_raw_fd(), b.as_ptr() as *const _, 1) }, 1);
        assert!(wait_locked(&rd));
        drop(wr);
        assert!(!wait_locked(&rd));
    }
}
