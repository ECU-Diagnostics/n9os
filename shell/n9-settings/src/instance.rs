//! Один экземпляр: org.n9.Settings1 /org/n9/Settings Open(s page, s activation_token).
//! zbus 5 blocking, без tokio. Колбэк только кладёт пару в очередь и будит eventfd.

use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex};

use zbus::blocking::connection::Builder;
use zbus::blocking::Proxy;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::interface;

pub const NAME: &str = "org.n9.Settings1";
pub const PATH: &str = "/org/n9/Settings";

struct Settings1 {
    queue: Arc<Mutex<VecDeque<(String, String)>>>,
    fd: RawFd,
}

#[interface(name = "org.n9.Settings1")]
impl Settings1 {
    fn open(&self, page: String, activation_token: String) {
        match self.queue.lock() {
            Ok(mut q) => q.push_back((page, activation_token)),
            Err(p) => p.into_inner().push_back((page, activation_token)),
        }
        poke(self.fd);
    }
}

fn poke(fd: RawFd) {
    let one: u64 = 1;
    loop {
        let r = unsafe { libc::write(fd, &one as *const u64 as *const libc::c_void, 8) };
        if r == 8 {
            break;
        }
        if r < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
        }
        break;
    }
}

pub struct Instance {
    _conn: zbus::blocking::Connection,
    fd: OwnedFd,
    queue: Arc<Mutex<VecDeque<(String, String)>>>,
}

impl Instance {
    pub fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Сбросить eventfd и забрать накопившиеся Open. Пароль и токен сюда не пишутся.
    pub fn take(&self) -> Vec<(String, String)> {
        self.drain_fd();
        self.drain_queue()
    }

    fn drain_fd(&self) {
        let mut buf = [0u8; 8];
        loop {
            let r = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr() as *mut libc::c_void, 8) };
            if r < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if r == 0 {
                break;
            }
        }
    }

    fn drain_queue(&self) -> Vec<(String, String)> {
        let mut q = match self.queue.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        q.drain(..).collect()
    }
}

/// Занять имя. Если занято — Open(page, $XDG_ACTIVATION_TOKEN) и exit(0), окно не создаётся.
/// Нет шины — сообщение в stderr и None (одно окно без активации).
pub fn claim(page: &str) -> Option<Instance> {
    let builder = match Builder::session() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("n9-settings: нет сессионной шины D-Bus ({e}), работаем одним окном");
            return None;
        }
    };
    let raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if raw < 0 {
        eprintln!("n9-settings: eventfd: {}, работаем одним окном", std::io::Error::last_os_error());
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let iface = Settings1 { queue: Arc::clone(&queue), fd: fd.as_raw_fd() };
    let conn = match builder.serve_at(PATH, iface).and_then(|b| b.build()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("n9-settings: D-Bus ({e}), работаем одним окном");
            return None;
        }
    };
    match conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner) | Ok(RequestNameReply::AlreadyOwner) => {
            Some(Instance { _conn: conn, fd, queue })
        }
        Ok(_) | Err(zbus::Error::NameTaken) => {
            let token = std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
            if let Err(e) = forward(&conn, page, &token) {
                eprintln!("n9-settings: не удалось передать страницу существующему окну ({e})");
            }
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("n9-settings: не удалось занять {NAME} ({e}), работаем одним окном");
            None
        }
    }
}

fn forward(conn: &zbus::blocking::Connection, page: &str, token: &str) -> zbus::Result<()> {
    let proxy = Proxy::new(conn, NAME, PATH, NAME)?;
    let _: () = proxy.call("Open", &(page, token))?;
    Ok(())
}
