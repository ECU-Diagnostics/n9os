//! Диск и снимки btrfs. Только чтение: `df` и каталог `/.snapshots`.
//! Не вызывать `n9-snap` (он создаёт снимок) и не вызывать `btrfs subvolume delete`.

use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub mount: String,
    pub fs: String,
    pub total: u64,
    pub used: u64,
    pub avail: u64,
}

/// `df -B1 -P`. Пропускает заголовок. Числа — байты.
/// Если во второй колонке не число, это тип (`df -T`): его кладём в `fs`.
pub fn parse_df_p(text: &str) -> Vec<Volume> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 6 {
            continue;
        }
        let (fs, total_i, used_i, avail_i, mount_i) =
            if is_bytes(cols[1]) && is_bytes(cols[2]) && is_bytes(cols[3]) {
                (cols[0], 1, 2, 3, 5)
            } else if cols.len() >= 7 && is_bytes(cols[2]) && is_bytes(cols[3]) && is_bytes(cols[4]) {
                (cols[1], 2, 3, 4, 6)
            } else {
                continue;
            };
        let (Some(total), Some(used), Some(avail)) = (
            cols[total_i].parse::<u64>().ok(),
            cols[used_i].parse::<u64>().ok(),
            cols[avail_i].parse::<u64>().ok(),
        ) else {
            continue;
        };
        if mount_i >= cols.len() {
            continue;
        }
        out.push(Volume {
            mount: cols[mount_i..].join(" "),
            fs: fs.to_string(),
            total,
            used,
            avail,
        });
    }
    out
}

fn is_bytes(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snap {
    pub id: String,
    pub path: String,
}

/// Строка `btrfs subvolume list`: `ID 256 gen 9 top level 5 path .snapshots/20261025-090000-pacman`.
/// Только пути, где есть `.snapshots/` или `snapshots`.
pub fn parse_btrfs_subvol_list(text: &str) -> Vec<Snap> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((head, path)) = line.split_once(" path ") else {
            continue;
        };
        let path = path.trim();
        if path.is_empty() || !is_snapshot_path(path) {
            continue;
        }
        let id = head.split_whitespace().nth(1).unwrap_or("").trim();
        if id.is_empty() {
            continue;
        }
        out.push(Snap { id: id.to_string(), path: path.to_string() });
    }
    out
}

fn is_snapshot_path(path: &str) -> bool {
    path.contains(".snapshots/") || path.contains("snapshots")
}

/// Имена каталогов, по строке. `path` и `id` равны имени.
pub fn parse_snapshot_dir_names(text: &str) -> Vec<Snap> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != "." && *l != "..")
        .map(|name| Snap { id: name.to_string(), path: name.to_string() })
        .collect()
}

/// Доля `used/total`, зажатая в 0..=1. `total == 0` → 0, без деления.
pub fn used_fraction(used: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let ratio = (used as f64) / (total as f64);
    if !ratio.is_finite() {
        return 0.0;
    }
    ratio.clamp(0.0, 1.0) as f32
}

/// «22,0 ГБ из 64,0 ГБ».
pub fn usage_label(used: u64, total: u64) -> String {
    format!("{} из {}", format_bytes(used), format_bytes(total))
}

/// Десятичные единицы (1000). Меньше 1000 — «N Б», иначе одна цифра и запятая.
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    if n < 1000 {
        return format!("{n} Б");
    }
    let mut whole = n;
    let mut unit = 0usize;
    let mut rem = 0u64;
    while unit < 4 && whole >= 1000 {
        rem = whole % 1000;
        whole /= 1000;
        unit += 1;
    }
    let mut tenths = (rem + 50) / 100;
    if tenths >= 10 {
        whole += 1;
        tenths = 0;
    }
    if unit < UNITS.len() - 1 && whole >= 1000 {
        whole /= 1000;
        unit += 1;
        tenths = 0;
    }
    format!("{whole},{tenths} {}", UNITS[unit])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageSnapshot {
    pub volumes: Vec<Volume>,
    pub snaps: Vec<Snap>,
    pub error: String,
}

/// Читает `df -B1 -P` и имена в `/.snapshots`. `btrfs subvolume list` — только если бинарь есть.
/// При ошибке не паникует. Никогда не удаляет тома и не запускает `n9-snap`.
pub fn read_storage() -> StorageSnapshot {
    let mut error = String::new();
    let mut volumes = match Command::new("df").args(["-B1", "-P"]).output() {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            let v = parse_df_p(&text);
            if v.is_empty() && !out.status.success() {
                error = "не удалось прочитать df".to_string();
            }
            v
        }
        Err(_) => {
            error = "df недоступен".to_string();
            Vec::new()
        }
    };
    apply_fstypes(&mut volumes);

    let mut snaps = read_snapshot_dir();
    for s in read_btrfs_snaps() {
        let label = snap_leaf(&s.path);
        if !snaps.iter().any(|e| snap_leaf(&e.path) == label) {
            snaps.push(s);
        }
    }
    snaps.sort_by(|a, b| snap_leaf(&a.path).cmp(snap_leaf(&b.path)));
    StorageSnapshot { volumes, snaps, error }
}

fn snap_leaf(path: &str) -> &str {
    let p = path.trim_end_matches('/');
    match p.rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => name,
        _ => p,
    }
}

fn read_snapshot_dir() -> Vec<Snap> {
    let Ok(rd) = std::fs::read_dir("/.snapshots") else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(true);
        if is_dir {
            names.push(name);
        }
    }
    names.sort();
    parse_snapshot_dir_names(&names.join("\n"))
}

/// `btrfs subvolume list` — только чтение. `delete` и `n9-snap` сюда не попадают.
fn read_btrfs_snaps() -> Vec<Snap> {
    const LIST: &[&str] = &["subvolume", "list", "/"];
    const LIST_S: &[&str] = &["subvolume", "list", "-s", "/"];
    let Some(bin) = btrfs_bin() else {
        return Vec::new();
    };
    for args in [LIST, LIST_S] {
        if args.iter().any(|a| *a == "delete") {
            continue;
        }
        let Ok(out) = Command::new(&bin).args(args).output() else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let snaps = parse_btrfs_subvol_list(&text);
        if !snaps.is_empty() {
            return snaps;
        }
    }
    Vec::new()
}

fn btrfs_bin() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join("btrfs");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for cand in ["/usr/bin/btrfs", "/usr/sbin/btrfs", "/bin/btrfs", "/sbin/btrfs"] {
        let p = Path::new(cand);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    None
}

fn apply_fstypes(vols: &mut [Volume]) {
    let Ok(text) = std::fs::read_to_string("/proc/mounts") else {
        return;
    };
    let map: Vec<(String, String)> = text
        .lines()
        .filter_map(|line| {
            let mut p = line.split_whitespace();
            let _dev = p.next()?;
            let mnt = unescape_mount(p.next()?);
            let typ = p.next()?.to_string();
            Some((mnt, typ))
        })
        .collect();
    for v in vols.iter_mut() {
        if let Some((_, typ)) = map.iter().find(|(m, _)| m == &v.mount) {
            if !typ.is_empty() {
                v.fs = typ.clone();
            }
        }
    }
}

fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1].is_ascii_digit() {
            let oct = &s[i + 1..i + 4];
            if let Ok(v) = u8::from_str_radix(oct, 8) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_df_root_line() {
        let text = "\
Filesystem     1B-blocks         Used    Available Capacity Mounted on
/dev/root 64000000000 22000000000 42000000000 35% /
";
        let v = parse_df_p(text);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].mount, "/");
        assert_eq!(v[0].fs, "/dev/root");
        assert_eq!(v[0].total, 64_000_000_000);
        assert_eq!(v[0].used, 22_000_000_000);
        assert_eq!(v[0].avail, 42_000_000_000);
    }

    #[test]
    fn parse_btrfs_drops_non_snapshot() {
        let text = "\
ID 256 gen 9 top level 5 path .snapshots/20261025-090000-pacman
ID 257 gen 10 top level 5 path @home
";
        let s = parse_btrfs_subvol_list(text);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].id, "256");
        assert_eq!(s[0].path, ".snapshots/20261025-090000-pacman");
    }

    #[test]
    fn used_fraction_clamps() {
        assert_eq!(used_fraction(100, 50), 1.0);
        assert_eq!(used_fraction(0, 64_000_000_000), 0.0);
        assert_eq!(used_fraction(5, 0), 0.0);
        let mid = used_fraction(22_000_000_000, 64_000_000_000);
        assert!((mid - (22.0 / 64.0)).abs() < 0.001);
    }

    #[test]
    fn format_bytes_decimal_comma() {
        assert_eq!(format_bytes(1_500_000), "1,5 МБ");
        assert_eq!(format_bytes(22_000_000_000), "22,0 ГБ");
        assert_eq!(format_bytes(64_000_000_000), "64,0 ГБ");
    }

    #[test]
    fn snapshot_dir_names() {
        let s = parse_snapshot_dir_names("20261025-090000-pacman\n\n20261024-183000-manual\n");
        assert_eq!(
            s,
            vec![
                Snap { id: "20261025-090000-pacman".into(), path: "20261025-090000-pacman".into() },
                Snap { id: "20261024-183000-manual".into(), path: "20261024-183000-manual".into() },
            ]
        );
    }
}
