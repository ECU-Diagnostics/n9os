//! Сведения о телефоне. IMEI только маской из `modem`. Серийный номер не читается.

use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AboutInfo {
    pub model: String,
    pub kernel: String,
    pub pretty: String,
    pub version: String,
    pub hostname: String,
    pub imei_masked: String,
    pub cpu: String,
    pub ram: String,
    pub display: String,
    pub gpu: String,
}

/// `(PRETTY_NAME, VERSION` если есть, иначе `VERSION_ID`)`. Кавычки снимаются.
pub fn parse_os_release(text: &str) -> (String, String) {
    let mut pretty = String::new();
    let mut version = String::new();
    let mut version_id = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = unquote(v.trim());
        match k.trim() {
            "PRETTY_NAME" => pretty = v,
            "VERSION" => version = v,
            "VERSION_ID" => version_id = v,
            _ => {}
        }
    }
    if version.is_empty() {
        version = version_id;
    }
    (pretty, version)
}

fn unquote(v: &str) -> String {
    let b = v.as_bytes();
    if b.len() >= 2 && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'')) {
        return v[1..v.len() - 1].replace("\\\"", "\"").replace("\\\\", "\\");
    }
    v.to_string()
}

pub fn demo_about() -> AboutInfo {
    AboutInfo {
        model: "Meizu Note 9".to_string(),
        kernel: "7.3.0-n9".to_string(),
        pretty: "Arch Linux ARM".to_string(),
        version: "rolling".to_string(),
        hostname: "note9".to_string(),
        imei_masked: "•••••••••••1234".to_string(),
        cpu: "Kryo 470, 8 ядер".to_string(),
        ram: "4,0 ГБ".to_string(),
        display: "1080×2340".to_string(),
        gpu: "freedreno".to_string(),
    }
}

/// Модель — device-tree `model` (NUL обрезается), иначе «Meizu Note 9».
/// Ядро — `/proc/sys/kernel/osrelease`. ОС — `/etc/os-release`.
/// Имя — `/etc/hostname`, иначе `HOSTNAME`, иначе команда `hostname`.
/// IMEI — только `crate::modem::current_imei_masked()`. Пустое → «—».
/// cpu/ram/display/gpu читаются только если файл есть. Ошибки глотаются, пустое → «—».
pub fn read_about() -> AboutInfo {
    let model = read_model();
    let kernel = read_trim("/proc/sys/kernel/osrelease");
    let (pretty, version) = match std::fs::read_to_string("/etc/os-release") {
        Ok(text) => parse_os_release(&text),
        Err(_) => (String::new(), String::new()),
    };
    let hostname = read_hostname();
    let imei_masked = present_imei(&crate::modem::current_imei_masked());
    AboutInfo {
        model: if model.is_empty() { "Meizu Note 9".to_string() } else { model },
        kernel: dash_if_empty(kernel),
        pretty: dash_if_empty(pretty),
        version: dash_if_empty(version),
        hostname: dash_if_empty(hostname),
        imei_masked,
        cpu: read_cpu(),
        ram: read_ram(),
        display: read_display(),
        gpu: read_gpu(),
    }
}

/// Пустой IMEI и прежняя заглушка «недоступно» наружу — «—». Маска с точками сохраняется.
pub fn present_imei(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t == "недоступно" {
        "—".to_string()
    } else {
        t.to_string()
    }
}

/// `model name`, иначе `Processor`, иначе `Hardware`. Число строк `processor` — «N ядер».
/// Имя не подставляется: нет ни имени, ни ядер → «—».
pub fn parse_cpuinfo(text: &str) -> String {
    let mut model_name = String::new();
    let mut processor_name = String::new();
    let mut hardware = String::new();
    let mut cores = 0usize;
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let key = k.trim();
        let val = v.trim().trim_matches('\0');
        if key == "processor" {
            cores += 1;
            continue;
        }
        if val.is_empty() {
            continue;
        }
        match key {
            "model name" if model_name.is_empty() => model_name = val.to_string(),
            "Processor" if processor_name.is_empty() => processor_name = val.to_string(),
            "Hardware" if hardware.is_empty() => hardware = val.to_string(),
            _ => {}
        }
    }
    let name = if !model_name.is_empty() {
        model_name
    } else if !processor_name.is_empty() {
        processor_name
    } else {
        hardware
    };
    if name.is_empty() && cores == 0 {
        return "—".into();
    }
    if name.is_empty() {
        return cores_label(cores);
    }
    if cores == 0 {
        return name;
    }
    format!("{name}, {}", cores_label(cores))
}

fn cores_label(n: usize) -> String {
    let n100 = n % 100;
    let n10 = n % 10;
    let word = if (11..=14).contains(&n100) {
        "ядер"
    } else {
        match n10 {
            1 => "ядро",
            2..=4 => "ядра",
            _ => "ядер",
        }
    };
    format!("{n} {word}")
}

/// `MemTotal` в КиБ → «N,N ГБ» (1024×1024 КиБ = 1 ГБ, один знак, запятая). Нет строки → «—».
pub fn parse_meminfo_ram(text: &str) -> String {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("MemTotal:") else { continue };
        let Some(num) = rest.split_whitespace().next() else { continue };
        let Ok(kib) = num.parse::<u64>() else { continue };
        return format_kib_gb(kib);
    }
    "—".into()
}

pub fn format_kib_gb(kib: u64) -> String {
    let denom: u128 = 1024 * 1024;
    let tenths = (u128::from(kib) * 10 + denom / 2) / denom;
    format!("{},{} ГБ", tenths / 10, tenths % 10)
}

/// `virtual_size`: «1080,2340» или «1080x2340» → «1080×2340». Мусор → «—».
pub fn parse_fb_virtual_size(text: &str) -> String {
    let t = text.trim().trim_matches('\0');
    let parts: Vec<&str> = t
        .split(|c: char| c == ',' || c == 'x' || c == 'X' || c == '×' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 2 {
        let (w, h) = (parts[0].trim(), parts[1].trim());
        if !w.is_empty()
            && !h.is_empty()
            && w.chars().all(|c| c.is_ascii_digit())
            && h.chars().all(|c| c.is_ascii_digit())
        {
            return format!("{w}\u{00d7}{h}");
        }
    }
    "—".into()
}

/// Текст uevent: `DRIVER`, иначе `OF_NAME`. Пусто → «—». Это не путь к `/dev/dri`.
pub fn parse_gpu_uevent(text: &str) -> String {
    let mut driver = String::new();
    let mut of_name = String::new();
    for line in text.lines() {
        let line = line.trim().trim_matches('\0');
        if let Some(v) = line.strip_prefix("DRIVER=") {
            if driver.is_empty() {
                driver = v.trim().to_string();
            }
        } else if let Some(v) = line.strip_prefix("OF_NAME=") {
            if of_name.is_empty() {
                of_name = v.trim().to_string();
            }
        }
    }
    let name = if !driver.is_empty() { driver } else { of_name };
    if name.is_empty() { "—".into() } else { name }
}

const GPU_UEVENT: &str = "/sys/class/drm/card0/device/uevent";

fn read_cpu() -> String {
    match read_text_if_file("/proc/cpuinfo") {
        Some(text) => parse_cpuinfo(&text),
        None => "—".into(),
    }
}

fn read_ram() -> String {
    match read_text_if_file("/proc/meminfo") {
        Some(text) => parse_meminfo_ram(&text),
        None => "—".into(),
    }
}

fn read_display() -> String {
    match read_text_if_file("/sys/class/graphics/fb0/virtual_size") {
        Some(text) => parse_fb_virtual_size(&text),
        None => "—".into(),
    }
}

fn read_gpu() -> String {
    // Только текст uevent. /dev/dri не открываем.
    match read_text_if_file(GPU_UEVENT) {
        Some(text) => parse_gpu_uevent(&text),
        None => "—".into(),
    }
}

fn read_text_if_file(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    if !p.is_file() {
        return None;
    }
    let bytes = std::fs::read(p).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn dash_if_empty(s: String) -> String {
    if s.is_empty() { "—".to_string() } else { s }
}

fn read_model() -> String {
    // Только model. serial-number и debugfs не открываем.
    for path in ["/proc/device-tree/model", "/sys/firmware/devicetree/base/model"] {
        if let Ok(bytes) = std::fs::read(path) {
            let s = String::from_utf8_lossy(&bytes);
            let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

fn read_trim(path: &str) -> String {
    std::fs::read_to_string(path)
        .map(|s| s.trim().trim_matches('\0').to_string())
        .unwrap_or_default()
}

fn read_hostname() -> String {
    if let Ok(s) = std::fs::read_to_string("/etc/hostname") {
        let s = s.trim().trim_matches('\0').lines().next().unwrap_or("").trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    if let Ok(s) = std::env::var("HOSTNAME") {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    if let Ok(out) = Command::new("hostname").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release_pretty_and_version_id() {
        let text = "\
NAME=\"Arch Linux ARM\"
PRETTY_NAME=\"Arch Linux ARM\"
ID=archarm
VERSION_ID=rolling
";
        let (pretty, version) = parse_os_release(text);
        assert_eq!(pretty, "Arch Linux ARM");
        assert_eq!(version, "rolling");
    }

    #[test]
    fn os_release_version_over_id() {
        let (pretty, version) = parse_os_release("PRETTY_NAME=\"Foo\"\nVERSION=\"1.2\"\nVERSION_ID=rolling\n");
        assert_eq!(pretty, "Foo");
        assert_eq!(version, "1.2");
    }

    #[test]
    fn empty_read_is_dash_not_panic() {
        let (pretty, version) = parse_os_release("");
        assert_eq!(pretty, "");
        assert_eq!(version, "");
        assert_eq!(dash_if_empty(String::new()), "—");
        assert_eq!(dash_if_empty("Arch".into()), "Arch");
        let demo = demo_about();
        assert_eq!(demo.model, "Meizu Note 9");
        assert!(demo.pretty.contains("Arch"));
        assert!(demo.imei_masked.ends_with("1234"));
        assert!(demo.imei_masked.contains('•'));
        assert!(!demo.imei_masked.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(demo.cpu, "Kryo 470, 8 ядер");
        assert_eq!(demo.ram, "4,0 ГБ");
        assert_eq!(demo.display, "1080×2340");
        assert_eq!(demo.gpu, "freedreno");
        assert_eq!(demo.kernel, "7.3.0-n9");
        assert_eq!(demo.version, "rolling");
        assert_eq!(demo.hostname, "note9");
    }

    #[test]
    fn meminfo_kib_to_gb_one_decimal() {
        let s = parse_meminfo_ram("MemTotal: 4048000 kB\nMemFree: 100 kB\n");
        let gb = 4048000.0_f64 / 1024.0 / 1024.0;
        assert!((gb - 3.86).abs() < 0.02);
        assert_eq!(s, "3,9 ГБ");
        assert!(s.contains("ГБ"));
        assert_eq!(parse_meminfo_ram(""), "—");
        assert_eq!(parse_meminfo_ram("MemFree: 10 kB\n"), "—");
    }

    #[test]
    fn empty_imei_is_dash() {
        assert_eq!(present_imei(""), "—");
        assert_eq!(present_imei("   "), "—");
        assert_eq!(present_imei("недоступно"), "—");
        assert_ne!(present_imei(""), "недоступно");
        assert_eq!(present_imei("•••••••••••1234"), "•••••••••••1234");
    }

    #[test]
    fn cpuinfo_name_cores_no_invented_name() {
        let mut lines = String::new();
        for i in 0..8 {
            lines.push_str(&format!("processor\t: {i}\n"));
            if i == 0 {
                lines.push_str("model name\t: Kryo\n");
            }
        }
        lines.push_str("Hardware\t: Qualcomm Technologies, Inc SDM710\n");
        assert_eq!(parse_cpuinfo(&lines), "Kryo, 8 ядер");
        assert_eq!(parse_cpuinfo("processor : 0\nprocessor : 1\nHardware : SDM710\n"), "SDM710, 2 ядра");
        assert_eq!(parse_cpuinfo(""), "—");
        assert!(!parse_cpuinfo("").contains("Kryo"));
        assert_eq!(parse_cpuinfo("processor : 0\n"), "1 ядро");
    }

    #[test]
    fn display_and_gpu_parse_text_only() {
        assert_eq!(parse_fb_virtual_size("1080,2340\n"), "1080×2340");
        assert_eq!(parse_fb_virtual_size("1080x2340"), "1080×2340");
        assert_eq!(parse_fb_virtual_size(""), "—");
        assert_eq!(parse_gpu_uevent("DRIVER=msm\nOF_NAME=gpu\n"), "msm");
        assert_eq!(parse_gpu_uevent("OF_NAME=adreno\n"), "adreno");
        assert_eq!(parse_gpu_uevent(""), "—");
        assert!(super::GPU_UEVENT.ends_with("device/uevent"));
        assert!(!super::GPU_UEVENT.contains("/dev/dri"));
    }
}
