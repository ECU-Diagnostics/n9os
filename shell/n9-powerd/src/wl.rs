//! Поток Wayland: ext-idle-notify-v1 (простой) и wlr-output-power-management-v1 (экран вкл/выкл).
use crate::msg::{Msg, WlCmd};
use std::os::fd::AsRawFd;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;
use wayland_client::protocol::{wl_output, wl_registry, wl_seat};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
    zwlr_output_power_v1::{self, ZwlrOutputPowerV1},
};

pub struct WlHandle {
    tx: Sender<WlCmd>,
    efd: Arc<EventFd>,
}

pub struct EventFd(i32);
impl EventFd {
    fn new() -> EventFd {
        EventFd(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })
    }
    fn signal(&self) {
        let one: u64 = 1;
        unsafe { libc::write(self.0, &one as *const u64 as *const _, 8) };
    }
    fn drain(&self) {
        let mut buf: u64 = 0;
        unsafe { libc::read(self.0, &mut buf as *mut u64 as *mut _, 8) };
    }
}
impl Drop for EventFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

impl WlHandle {
    pub fn send(&self, c: WlCmd) {
        if self.tx.send(c).is_ok() {
            self.efd.signal();
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Dim,
    Off,
}

/// Какие уведомления ext-idle-notify регистрировать. Третьего таймера нет:
/// Off уходит как Msg::IdleOff, Lock+ScreenOff делает logic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleArms {
    pub dim: bool,
    pub off: bool,
}

/// 0 мс — не регистрировать. Затемнение только если оно раньше выключения
/// (иначе экран уже погашен и dim бесполезен).
pub fn idle_arms(dim_ms: u32, off_ms: u32) -> IdleArms {
    IdleArms {
        dim: dim_ms > 0 && (off_ms == 0 || dim_ms < off_ms),
        off: off_ms > 0,
    }
}

struct St {
    tx: Sender<Msg>,
    dim_ms: u32,
    off_ms: u32,
    seat: Option<wl_seat::WlSeat>,
    notifier: Option<ExtIdleNotifierV1>,
    pm: Option<ZwlrOutputPowerManagerV1>,
    outputs: Vec<(u32, wl_output::WlOutput, Option<ZwlrOutputPowerV1>)>,
    notifs: Vec<ExtIdleNotificationV1>,
    want_power: Option<bool>,
}

impl St {
    fn rearm(&mut self, qh: &QueueHandle<St>) {
        for n in self.notifs.drain(..) {
            n.destroy();
        }
        let (Some(notifier), Some(seat)) = (&self.notifier, &self.seat) else { return };
        let arms = idle_arms(self.dim_ms, self.off_ms);
        if arms.dim {
            self.notifs.push(notifier.get_idle_notification(self.dim_ms, seat, qh, Kind::Dim));
        }
        if arms.off {
            self.notifs.push(notifier.get_idle_notification(self.off_ms, seat, qh, Kind::Off));
        }
    }

    fn ensure_output_powers(&mut self, qh: &QueueHandle<St>) {
        if let Some(pm) = &self.pm {
            for (name, out, p) in self.outputs.iter_mut() {
                if p.is_none() {
                    *p = Some(pm.get_output_power(out, qh, *name));
                }
            }
        }
    }

    fn set_power(&mut self, on: bool) {
        self.want_power = Some(on);
        let mode = if on { zwlr_output_power_v1::Mode::On } else { zwlr_output_power_v1::Mode::Off };
        for (_, _, p) in &self.outputs {
            if let Some(p) = p {
                p.set_mode(mode);
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for St {
    fn event(st: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<St>) {
        match ev {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_seat" if st.seat.is_none() => st.seat = Some(reg.bind(name, version.min(1), qh, ())),
                "ext_idle_notifier_v1" => st.notifier = Some(reg.bind(name, 1, qh, ())),
                "zwlr_output_power_manager_v1" => st.pm = Some(reg.bind(name, 1, qh, ())),
                "wl_output" => {
                    let o = reg.bind(name, version.min(1), qh, ());
                    st.outputs.push((name, o, None));
                    st.ensure_output_powers(qh);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                st.outputs.retain(|(n, _, p)| {
                    if *n == name {
                        if let Some(p) = p {
                            p.destroy();
                        }
                        false
                    } else {
                        true
                    }
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, Kind> for St {
    fn event(st: &mut Self, _: &ExtIdleNotificationV1, ev: ext_idle_notification_v1::Event, kind: &Kind, _: &Connection, _: &QueueHandle<St>) {
        let m = match (ev, kind) {
            (ext_idle_notification_v1::Event::Idled, Kind::Dim) => Msg::IdleDim,
            (ext_idle_notification_v1::Event::Idled, Kind::Off) => Msg::IdleOff,
            (ext_idle_notification_v1::Event::Resumed, _) => Msg::IdleResume,
            _ => return,
        };
        let _ = st.tx.send(m);
    }
}

impl Dispatch<ZwlrOutputPowerV1, u32> for St {
    fn event(st: &mut Self, _: &ZwlrOutputPowerV1, ev: zwlr_output_power_v1::Event, _: &u32, _: &Connection, _: &QueueHandle<St>) {
        match ev {
            zwlr_output_power_v1::Event::Mode { mode } => {
                let on = matches!(mode, wayland_client::WEnum::Value(zwlr_output_power_v1::Mode::On));
                let _ = st.tx.send(Msg::ScreenReported(on));
            }
            zwlr_output_power_v1::Event::Failed => eprintln!("n9-powerd: wlr-output-power: failed"),
            _ => {}
        }
    }
}

delegate_noop!(St: ignore wl_seat::WlSeat);
delegate_noop!(St: ignore wl_output::WlOutput);
delegate_noop!(St: ExtIdleNotifierV1);
delegate_noop!(St: ZwlrOutputPowerManagerV1);

pub fn spawn(tx: Sender<Msg>, dim_ms: u32, off_ms: u32) -> WlHandle {
    let (ctx, crx) = channel::<WlCmd>();
    let efd = Arc::new(EventFd::new());
    let efd2 = efd.clone();
    std::thread::Builder::new()
        .name("wayland".into())
        .spawn(move || loop {
            match run(&tx, &crx, &efd2, dim_ms, off_ms) {
                Ok(()) => return,
                Err(e) => eprintln!("n9-powerd: wayland: {e}; повтор через 3 с"),
            }
            std::thread::sleep(Duration::from_secs(3));
        })
        .ok();
    WlHandle { tx: ctx, efd }
}

fn run(tx: &Sender<Msg>, crx: &Receiver<WlCmd>, efd: &EventFd, dim_ms: u32, off_ms: u32) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let mut eq = conn.new_event_queue::<St>();
    let qh = eq.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut st = St { tx: tx.clone(), dim_ms, off_ms, seat: None, notifier: None, pm: None, outputs: Vec::new(), notifs: Vec::new(), want_power: None };
    eq.roundtrip(&mut st)?;
    st.ensure_output_powers(&qh);
    st.rearm(&qh);
    eq.roundtrip(&mut st)?;
    let _ = tx.send(Msg::WlReady { power_mgr: st.pm.is_some(), idle: st.notifier.is_some() });
    loop {
        while let Ok(c) = crx.try_recv() {
            match c {
                WlCmd::Power(on) => st.set_power(on),
                WlCmd::Rearm => st.rearm(&qh),
                WlCmd::SetIdle { dim_ms, off_ms } => {
                    st.dim_ms = dim_ms;
                    st.off_ms = off_ms;
                    st.rearm(&qh);
                }
            }
        }
        eq.flush()?;
        let guard = loop {
            match eq.prepare_read() {
                Some(g) => break g,
                None => {
                    eq.dispatch_pending(&mut st)?;
                }
            }
        };
        eq.flush()?;
        let wfd = guard.connection_fd().as_raw_fd();
        let mut fds = [
            libc::pollfd { fd: wfd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: efd.0, events: libc::POLLIN, revents: 0 },
        ];
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if r < 0 {
            drop(guard);
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err("poll".into());
        }
        if fds[0].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
            guard.read()?;
            eq.dispatch_pending(&mut st)?;
        } else {
            drop(guard);
        }
        if fds[1].revents & libc::POLLIN != 0 {
            efd.drain();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_timeout_skips_that_arm() {
        assert_eq!(idle_arms(0, 0), IdleArms { dim: false, off: false });
        assert_eq!(idle_arms(0, 40_000), IdleArms { dim: false, off: true });
        assert_eq!(idle_arms(30_000, 0), IdleArms { dim: true, off: false });
    }

    #[test]
    fn dim_only_when_strictly_before_off() {
        assert_eq!(idle_arms(30_000, 40_000), IdleArms { dim: true, off: true });
        assert_eq!(idle_arms(40_000, 40_000), IdleArms { dim: false, off: true });
        assert_eq!(idle_arms(50_000, 40_000), IdleArms { dim: false, off: true });
    }
}
