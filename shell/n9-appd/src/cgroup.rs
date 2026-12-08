//! cgroup v2: scope'ы приложений в `app.slice` пользовательского systemd.
//! Делегирование user@.service даёт пользователю писать cgroup.freeze/cgroup.kill/cpu.*.
use std::path::{Path, PathBuf};

const ROOT: &str = "/sys/fs/cgroup";

/// Каталог `…/user@UID.service/app.slice` по своей группе из `/proc/self/cgroup`.
pub fn app_slice() -> Option<PathBuf> {
    let s = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    app_slice_from(&s).map(|rel| Path::new(ROOT).join(rel))
}

pub fn app_slice_from(proc_cgroup: &str) -> Option<String> {
    let line = proc_cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    let i = line.find("/user@")?;
    let end = line[i + 1..].find('/').map(|j| i + 1 + j).unwrap_or(line.len());
    Some(format!("{}/app.slice", line[..end].trim_start_matches('/')))
}

/// Снять экранирование systemd (`\x2d` → `-`).
pub fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1] == b'x' {
            if let Some(v) = std::str::from_utf8(&b[i + 2..i + 4]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `app-<id>-<экземпляр>.scope` → id. Формы KDE/GNOME (`app-flatpak-<id>-<n>`, `app-gnome-<id>-<n>`) тоже.
pub fn scope_app_id(unit: &str) -> Option<String> {
    let mid = unit.strip_prefix("app-")?.strip_suffix(".scope")?;
    let (id, _inst) = mid.rsplit_once('-')?;
    let id = id.strip_prefix("flatpak-").or_else(|| id.strip_prefix("gnome-")).unwrap_or(id);
    let id = unescape(id);
    (!id.is_empty()).then_some(id)
}

/// Экземпляр (после последнего `-`): у предзапущенных демоном — токен.
pub fn scope_instance(unit: &str) -> Option<&str> {
    unit.strip_prefix("app-")?.strip_suffix(".scope")?.rsplit_once('-').map(|(_, i)| i)
}

/// Процесс `pid` в этой группе (cgroup.procs).
pub fn has_pid(dir: &Path, pid: i32) -> bool {
    std::fs::read_to_string(dir.join("cgroup.procs"))
        .map(|s| s.lines().any(|l| l.trim().parse::<i32>().ok() == Some(pid)))
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub unit: String,
    pub app_id: String,
    pub dir: PathBuf,
}

pub fn scan(slice: &Path) -> Vec<Scope> {
    let Ok(rd) = std::fs::read_dir(slice) else { return Vec::new() };
    let mut v: Vec<Scope> = rd
        .flatten()
        .filter_map(|e| {
            let unit = e.file_name().to_string_lossy().into_owned();
            let app_id = scope_app_id(&unit)?;
            let dir = e.path();
            dir.is_dir().then_some(Scope { unit, app_id, dir })
        })
        .collect();
    v.sort_by(|a, b| a.unit.cmp(&b.unit));
    v
}

fn events_flag(dir: &Path, key: &str) -> Option<bool> {
    let s = std::fs::read_to_string(dir.join("cgroup.events")).ok()?;
    s.lines().find_map(|l| l.strip_prefix(key)?.trim().parse::<u8>().ok()).map(|v| v == 1)
}

pub fn populated(dir: &Path) -> bool {
    events_flag(dir, "populated ").unwrap_or(false)
}

pub fn is_frozen(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("cgroup.freeze")).map(|s| s.trim() == "1").unwrap_or(false)
}

pub fn set_frozen(dir: &Path, on: bool) -> bool {
    std::fs::write(dir.join("cgroup.freeze"), if on { "1" } else { "0" }).is_ok()
}

/// Возраст каталога cgroup (по mtime), мс; `None` — не узнать.
pub fn age_ms(dir: &Path) -> Option<u64> {
    let m = std::fs::metadata(dir).ok()?.modified().ok()?;
    std::time::SystemTime::now().duration_since(m).ok().map(|d| (d.as_millis() as u64).min(60_000))
}

pub fn memory(dir: &Path) -> u64 {
    std::fs::read_to_string(dir.join("memory.current")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// Все PID группы (включая вложенные группы).
pub fn pids(dir: &Path) -> Vec<i32> {
    let mut v: Vec<i32> = std::fs::read_to_string(dir.join("cgroup.procs"))
        .map(|s| s.lines().filter_map(|l| l.trim().parse().ok()).collect())
        .unwrap_or_default();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                v.extend(pids(&e.path()));
            }
        }
    }
    v
}

pub fn signal_all(dir: &Path, sig: i32) {
    for p in pids(dir) {
        if p > 1 {
            unsafe {
                libc::kill(p, sig);
            }
        }
    }
}

/// SIGKILL всей группе: `cgroup.kill` (ядро ≥ 5.14), иначе по PID.
pub fn kill_all(dir: &Path) {
    if std::fs::write(dir.join("cgroup.kill"), "1").is_err() {
        signal_all(dir, libc::SIGKILL);
    }
}

/// cpu.weight; если контроллер cpu не включён в app.slice — через systemd (он включит его сам).
pub fn set_weight(dir: &Path, unit: &str, w: u32) {
    let f = dir.join("cpu.weight");
    if f.exists() {
        if std::fs::write(&f, w.to_string()).is_ok() {
            return;
        }
    }
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "set-property", "--runtime", unit, &format!("CPUWeight={w}")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

/// cpu.uclamp.min в процентах (есть только при CONFIG_UCLAMP_TASK_GROUP); нет файла — молча.
pub fn set_uclamp_min(dir: &Path, pct: u32) {
    let f = dir.join("cpu.uclamp.min");
    if f.exists() {
        let _ = std::fs::write(f, format!("{}.00", pct.min(100)));
    }
}

/// scope процесса по `/proc/<pid>/cgroup` (последний компонент, оканчивающийся на `.scope`).
pub fn scope_of_pid(pid: u32) -> Option<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    scope_from_cgroup(&s)
}

pub fn scope_from_cgroup(proc_cgroup: &str) -> Option<String> {
    let line = proc_cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    line.split('/').rev().find(|c| c.starts_with("app-") && c.ends_with(".scope")).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_path() {
        let s = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/n9-appd.service\n";
        assert_eq!(app_slice_from(s).as_deref(), Some("user.slice/user-1000.slice/user@1000.service/app.slice"));
        let s = "0::/user.slice/user-1000.slice/user@1000.service/session.slice/x.service\n";
        assert_eq!(app_slice_from(s).as_deref(), Some("user.slice/user-1000.slice/user@1000.service/app.slice"));
        assert_eq!(app_slice_from("0::/system.slice/foo.service\n"), None);
    }

    #[test]
    fn scope_names() {
        assert_eq!(scope_app_id("app-org.kde.kalk-1a2b.scope").as_deref(), Some("org.kde.kalk"));
        assert_eq!(scope_app_id("app-org.kde.plasma_settings-5.scope").as_deref(), Some("org.kde.plasma_settings"));
        assert_eq!(scope_app_id("app-org.kde.plasma\\x2dsettings-5.scope").as_deref(), Some("org.kde.plasma-settings"));
        assert_eq!(scope_app_id("app-flatpak-org.foo.Bar-123.scope").as_deref(), Some("org.foo.Bar"));
        assert_eq!(scope_app_id("app-org.kde.kalk@autostart.service"), None);
        assert_eq!(scope_app_id("n9-appd.service"), None);
        assert_eq!(scope_app_id("app-x.scope"), None);
        assert_eq!(scope_instance("app-org.kde.kalk-p1f.scope"), Some("p1f"));
    }

    #[test]
    fn scope_of_proc() {
        let s = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-firefox-ab.scope\n";
        assert_eq!(scope_from_cgroup(s).as_deref(), Some("app-firefox-ab.scope"));
        assert_eq!(scope_from_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/n9-shell.service\n"), None);
    }

    #[test]
    fn fake_tree() {
        let d = std::env::temp_dir().join(format!("n9-appd-cg-{}", std::process::id()));
        let s = d.join("app-org.kde.kalk-1.scope");
        std::fs::create_dir_all(s.join("sub")).unwrap();
        std::fs::create_dir_all(d.join("n9-appd.service")).unwrap();
        std::fs::write(s.join("cgroup.procs"), "10\n11\n").unwrap();
        std::fs::write(s.join("sub/cgroup.procs"), "12\n").unwrap();
        std::fs::write(s.join("cgroup.events"), "populated 1\nfrozen 0\n").unwrap();
        std::fs::write(s.join("memory.current"), "4096\n").unwrap();
        std::fs::write(s.join("cgroup.freeze"), "0\n").unwrap();
        let v = scan(&d);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].app_id, "org.kde.kalk");
        assert!(populated(&s));
        assert_eq!(memory(&s), 4096);
        let mut p = pids(&s);
        p.sort();
        assert_eq!(p, vec![10, 11, 12]);
        assert!(!is_frozen(&s));
        assert!(set_frozen(&s, true));
        assert!(is_frozen(&s));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
