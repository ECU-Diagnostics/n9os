//! Память, PSI и батарея — дешёвое чтение /proc и /sys.
use std::path::Path;

pub fn mem_available_mb() -> Option<u64> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

pub fn parse_meminfo(s: &str) -> Option<u64> {
    let kb: u64 = s.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?.split_whitespace().next()?.parse().ok()?;
    Some(kb / 1024)
}

/// `(some avg10, full avg10)` из /proc/pressure/memory.
pub fn psi_memory() -> Option<(f64, f64)> {
    parse_psi(&std::fs::read_to_string("/proc/pressure/memory").ok()?)
}

pub fn parse_psi(s: &str) -> Option<(f64, f64)> {
    let avg10 = |kind: &str| -> Option<f64> {
        let l = s.lines().find(|l| l.starts_with(kind))?;
        l.split_whitespace().find_map(|w| w.strip_prefix("avg10="))?.parse().ok()
    };
    Some((avg10("some")?, avg10("full").unwrap_or(0.0)))
}

/// `(заряд %, на зарядке)`; `None` — батареи нет.
pub fn battery() -> Option<(u32, bool)> {
    battery_in(Path::new("/sys/class/power_supply"))
}

pub fn battery_in(root: &Path) -> Option<(u32, bool)> {
    let read = |p: &Path, f: &str| std::fs::read_to_string(p.join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
    let mut bat = None;
    let mut online = false;
    for e in std::fs::read_dir(root).ok()?.flatten() {
        let p = e.path();
        match read(&p, "type").as_str() {
            "Battery" if bat.is_none() => {
                if let Ok(c) = read(&p, "capacity").parse::<u32>() {
                    let st = read(&p, "status");
                    bat = Some((c, st == "Charging" || st == "Full"));
                }
            }
            "Mains" | "USB" | "USB_PD" | "USB_C" | "Wireless" => online |= read(&p, "online") == "1",
            _ => {}
        }
    }
    bat.map(|(c, ch)| (c, ch || online))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo() {
        assert_eq!(parse_meminfo("MemTotal: 5000000 kB\nMemFree: 1 kB\nMemAvailable:    2048000 kB\n"), Some(2000));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn psi() {
        let s = "some avg10=12.50 avg60=1.00 avg300=0.00 total=1\nfull avg10=3.25 avg60=0.00 avg300=0.00 total=0\n";
        assert_eq!(parse_psi(s), Some((12.5, 3.25)));
    }

    #[test]
    fn battery_sysfs() {
        let d = std::env::temp_dir().join(format!("n9-appd-ps-{}", std::process::id()));
        let b = d.join("battery");
        let u = d.join("usb");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&u).unwrap();
        std::fs::write(b.join("type"), "Battery\n").unwrap();
        std::fs::write(b.join("capacity"), "15\n").unwrap();
        std::fs::write(b.join("status"), "Discharging\n").unwrap();
        std::fs::write(u.join("type"), "USB\n").unwrap();
        std::fs::write(u.join("online"), "0\n").unwrap();
        assert_eq!(battery_in(&d), Some((15, false)));
        std::fs::write(u.join("online"), "1\n").unwrap();
        assert_eq!(battery_in(&d), Some((15, true)));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
