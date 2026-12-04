//! Подсветка, фонарик и батарея через атрибуты sysfs (как в n9-shell/src/sys.rs). Никакого debugfs.
use crate::status::{BatteryStatus, HwStatus};
use std::fs;

pub const BL: &str = "/sys/class/backlight/backlight";
pub const TORCH: &str = "/sys/class/leds/white:flash";
pub const BAT: &str = "/sys/class/power_supply/pm6150-battery";

fn rd(p: &str) -> String {
    fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub fn brightness() -> f32 {
    let max: f32 = rd(&format!("{BL}/max_brightness")).parse().unwrap_or(4095.0);
    rd(&format!("{BL}/brightness")).parse::<f32>().unwrap_or(0.0) / max.max(1.0)
}

/// 0..1, нижний предел 2 %, чтобы не погасить экран насовсем.
pub fn set_brightness(v: f32) -> std::io::Result<()> {
    let max: f32 = rd(&format!("{BL}/max_brightness")).parse().unwrap_or(4095.0);
    let raw = (v.clamp(0.02, 1.0) * max) as u32;
    fs::write(format!("{BL}/brightness"), raw.to_string())
}

pub fn torch() -> bool {
    rd(&format!("{TORCH}/brightness")).parse::<i32>().unwrap_or(0) > 0
}

pub fn set_torch(on: bool) -> std::io::Result<()> {
    fs::write(format!("{TORCH}/brightness"), if on { "128" } else { "0" })
}

pub fn hw() -> HwStatus {
    HwStatus { brightness: brightness(), torch: torch() }
}

pub fn battery() -> BatteryStatus {
    let cap = rd(&format!("{BAT}/capacity"));
    if cap.is_empty() {
        return BatteryStatus { percent: -1.0, source: "sysfs", ..Default::default() };
    }
    let st = rd(&format!("{BAT}/status"));
    BatteryStatus {
        present: true,
        percent: cap.parse().unwrap_or(-1.0),
        charging: st == "Charging",
        full: st == "Full",
        source: "sysfs",
        ..Default::default()
    }
}
