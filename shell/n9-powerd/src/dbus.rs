//! DBus-интерфейс org.n9.Power1 @ /org/n9/Power (контракт COMMON.md).
use crate::msg::{Cmd, Msg};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use zbus::object_server::SignalEmitter;

pub const PATH: &str = "/org/n9/Power";
pub const IFACE: &str = "org.n9.Power1";

#[derive(Default)]
pub struct Shared {
    brightness_bits: AtomicU64,
    pub screen_on: Arc<AtomicBool>,
}
impl Shared {
    pub fn brightness(&self) -> f64 {
        f64::from_bits(self.brightness_bits.load(Ordering::Relaxed))
    }
    pub fn set_brightness(&self, v: f64) {
        self.brightness_bits.store(v.to_bits(), Ordering::Relaxed)
    }
}

pub struct Power {
    pub tx: Mutex<Sender<Msg>>,
    pub shared: Arc<Shared>,
    pub allow_suspend: bool,
}

impl Power {
    fn cmd(&self, c: Cmd) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Msg::Cmd(c));
        }
    }
}

/// Suspend только если `allow_suspend`. Иначе метод D-Bus остаётся NotSupported и logind не зовётся.
pub fn suspend_result(allow: bool) -> Result<(), &'static str> {
    if allow {
        Ok(())
    } else {
        Err("Suspend отключён (allow_suspend=false в power.toml)")
    }
}

#[zbus::interface(name = "org.n9.Power1")]
impl Power {
    fn lock(&self) {
        self.cmd(Cmd::Lock)
    }
    #[zbus(name = "ScreenOff")]
    fn sleep_screen(&self) {
        self.cmd(Cmd::ScreenOff)
    }
    #[zbus(name = "ScreenOn")]
    fn wake_screen(&self) {
        self.cmd(Cmd::ScreenOn)
    }
    fn suspend(&self) -> zbus::fdo::Result<()> {
        if let Err(e) = suspend_result(self.allow_suspend) {
            return Err(zbus::fdo::Error::NotSupported(e.into()));
        }
        self.cmd(Cmd::Suspend);
        Ok(())
    }
    fn reboot(&self) {
        self.cmd(Cmd::Reboot)
    }
    fn power_off(&self) {
        self.cmd(Cmd::PowerOff)
    }
    fn set_brightness(&self, level: f64) {
        self.cmd(Cmd::SetBrightness(level))
    }

    #[zbus(property)]
    fn brightness(&self) -> f64 {
        self.shared.brightness()
    }
    #[zbus(property)]
    fn screen_on(&self) -> bool {
        self.shared.screen_on.load(Ordering::Relaxed)
    }

    #[zbus(signal)]
    async fn volume_key(emitter: &SignalEmitter<'_>, delta: i32) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn power_key(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn volume_changed(emitter: &SignalEmitter<'_>, level: f64, muted: bool) -> zbus::Result<()>;
    /// Дополнение к контракту: нажата кнопка во время входящего звонка — заглушить звонок.
    #[zbus(signal)]
    async fn ringer_silence(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::suspend_result;

    #[test]
    fn suspend_gated_by_allow_suspend() {
        let err = suspend_result(false).unwrap_err();
        assert!(err.contains("allow_suspend"), "{err}");
        assert!(suspend_result(true).is_ok());
    }
}
