//! Батарея: UPower (DisplayDevice), запасной путь — sysfs.
//!
//! `Device.State`: 1 (Charging) и 5 (PendingCharge) — charging;
//! 4 (FullyCharged) — full. Остальные значения зарядкой не считаются.
use crate::dbusutil::*;
use crate::status::BatteryStatus;
use zbus::blocking::Connection;

pub const DEST: &str = "org.freedesktop.UPower";
pub const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const I_DEV: &str = "org.freedesktop.UPower.Device";

pub fn read(c: Option<&Connection>) -> BatteryStatus {
    if let Some(c) = c {
        if let Ok(d) = get_all(c, DEST, DISPLAY, I_DEV) {
            if p::<bool>(&d, "IsPresent").unwrap_or(false) {
                // 1 и 5 = charging, 4 = full. EnergyRate — ватты, Temperature — через normalize_temp.
                let state: u32 = p(&d, "State").unwrap_or(0);
                return BatteryStatus {
                    present: true,
                    percent: p::<f64>(&d, "Percentage").unwrap_or(-1.0),
                    charging: state == 1 || state == 5,
                    full: state == 4,
                    time_to_empty: p::<i64>(&d, "TimeToEmpty").unwrap_or(0),
                    time_to_full: p::<i64>(&d, "TimeToFull").unwrap_or(0),
                    source: "upower",
                    energy_rate_w: finite_or_zero(p::<f64>(&d, "EnergyRate").unwrap_or(0.0)),
                    temperature_c: normalize_temp(p::<f64>(&d, "Temperature").unwrap_or(0.0)),
                };
            }
        }
    }
    crate::sysfs::battery()
}

/// `Temperature` UPower: сейчас градусы Цельсия, раньше — десятые (сырое > 200).
/// NaN, бесконечность и отрицательное — неизвестно (0).
pub fn normalize_temp(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0.0;
    }
    let t = if raw > 200.0 { raw / 10.0 } else { raw };
    if t.is_finite() && t > 0.0 { t } else { 0.0 }
}

fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::normalize_temp;

    #[test]
    fn temperature_scale_and_unknown() {
        assert_eq!(normalize_temp(0.0), 0.0);
        assert_eq!(normalize_temp(-3.0), 0.0);
        assert_eq!(normalize_temp(f64::NAN), 0.0);
        assert_eq!(normalize_temp(f64::INFINITY), 0.0);
        assert_eq!(normalize_temp(f64::NEG_INFINITY), 0.0);
        assert_eq!(normalize_temp(25.0), 25.0);
        assert_eq!(normalize_temp(45.0), 45.0);
        // Ровно 200 не делится: порог строгий.
        assert_eq!(normalize_temp(200.0), 200.0);
        assert_eq!(normalize_temp(250.0), 25.0);
        assert_eq!(normalize_temp(450.0), 45.0);
        assert_eq!(normalize_temp(210.0), 21.0);
    }
}
