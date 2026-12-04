//! n9-sys — системные клиенты N9OS. Всё событийное: D-Bus сигналы (zbus 5, блокирующий API),
//! `pactl subscribe` для громкости; ни одного таймера-опроса.
pub mod audio;
pub mod battery;
pub mod bluez;
pub mod dbusutil;
pub mod eventfd;
pub mod mm;
pub mod nm;
pub mod status;
pub mod sysfs;
pub mod upower;
pub mod watcher;

pub use dbusutil::{Error, Result};
pub use status::*;
pub use watcher::{Config, Watcher};
