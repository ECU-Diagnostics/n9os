//! Сообщения между потоками (все ведут в контроллер).
use crate::logic::{CallState, Key};

#[derive(Debug)]
pub enum Cmd {
    Lock,
    ScreenOff,
    ScreenOn,
    Suspend,
    Reboot,
    PowerOff,
    SetBrightness(f64),
}

#[derive(Debug)]
pub enum Msg {
    Key { key: Key, value: i32 },
    IdleDim,
    IdleOff,
    IdleResume,
    Call(CallState),
    ScreenReported(bool),
    WlReady { power_mgr: bool, idle: bool },
    Cmd(Cmd),
    /// Снимок power.toml, battery-saver и люкс. `gen` — поколение ручной яркости.
    Ambient(Ambient),
    Quit,
}

#[derive(Debug)]
pub struct Ambient {
    pub dim_ms: u32,
    pub off_ms: u32,
    pub saver: bool,
    pub auto: bool,
    pub brightness: Option<f64>,
    pub lux: Option<f64>,
    pub gen: u64,
}

/// Команды потоку Wayland.
#[derive(Debug)]
pub enum WlCmd {
    Power(bool),
    Rearm,
    SetIdle { dim_ms: u32, off_ms: u32 },
}
