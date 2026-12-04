// КОНТРАКТ: tiles, on_tap, poll.
// Плитки: «Кофеин» (ord 11), «Раздача» (12), «Клавиатура» (13), «Автоповорот» (14), «Геопозиция» (16).
// Заголовок не длиннее 14 символов (chars, не байты). Подписи «Вкл»/«Выкл». У включённой раздачи непустой SSID заменяет подпись.
// Кофеин и раздача — Action::SetCaffeine / SetHotspot. Шторку не закрывать. Имя соединения nmcli остаётся «Hotspot».
// Клавиатура: pid-файл $XDG_RUNTIME_DIR/n9-keyboard.pid (иначе /tmp). N9_DUMP — без spawn и без kill.
// Включение: не поднимать второй процесс, если pid > 1 и /proc жив. Выключение: SIGTERM только при pid > 1, затем удалить pid-файл.
// Автоповорот и геопозиция — prefs autorotate и location (1/0). Поворот применяет только композитор (заявка L9).
// Не показывать «Недоступно». Не добавлять плитки «Экраны» и «Док-станция».
use super::shade::{self, TileSpec};
use super::{Action, Shell, Tile};
use std::path::Path;

#[derive(Default)]
pub(super) struct State {
    pub keyboard: bool,
    pub rotate: bool,
    pub location: bool,
}

pub(super) fn tiles(shell: &Shell) -> Vec<TileSpec> {
    let st = &shell.st;
    let hs = if st.hotspot && !st.hotspot_ssid.is_empty() {
        st.hotspot_ssid.clone()
    } else {
        onoff(st.hotspot)
    };
    vec![
        shade::spec(11, Tile::Caffeine, "system-suspend-hibernate", "Кофеин", onoff(st.caffeine), st.caffeine, true),
        shade::spec(12, Tile::Hotspot, "network-wireless-hotspot", "Раздача", hs, st.hotspot, true),
        shade::spec(
            13,
            Tile::Keyboard,
            "input-keyboard-virtual",
            "Клавиатура",
            onoff(shell.extra.keyboard),
            shell.extra.keyboard,
            true,
        ),
        shade::spec(14, Tile::Rotate, "rotation-allowed", "Автоповорот", onoff(shell.extra.rotate), shell.extra.rotate, true),
        shade::spec(16, Tile::Location, "find-location", "Геопозиция", onoff(shell.extra.location), shell.extra.location, true),
    ]
}

pub(super) fn on_tap(shell: &mut Shell, id: Tile) -> bool {
    match id {
        Tile::Caffeine => {
            shell.st.caffeine = !shell.st.caffeine;
            shell.actions.push(Action::SetCaffeine(shell.st.caffeine));
            true
        }
        Tile::Hotspot => {
            shell.st.hotspot = !shell.st.hotspot;
            shell.actions.push(Action::SetHotspot(shell.st.hotspot));
            true
        }
        Tile::Keyboard => {
            shell.extra.keyboard = !shell.extra.keyboard;
            apply_keyboard(shell.extra.keyboard);
            true
        }
        Tile::Rotate => {
            shell.extra.rotate = !shell.extra.rotate;
            let _ = crate::sys::write_pref("autorotate", if shell.extra.rotate { "1\n" } else { "0\n" });
            true
        }
        Tile::Location => {
            shell.extra.location = !shell.extra.location;
            let _ = crate::sys::write_pref("location", if shell.extra.location { "1\n" } else { "0\n" });
            true
        }
        _ => false,
    }
}

pub(super) fn poll(shell: &mut Shell) -> bool {
    let keyboard = keyboard_running();
    let rotate = crate::sys::pref_flag("autorotate");
    let location = crate::sys::pref_flag("location");
    let ch = keyboard != shell.extra.keyboard || rotate != shell.extra.rotate || location != shell.extra.location;
    shell.extra.keyboard = keyboard;
    shell.extra.rotate = rotate;
    shell.extra.location = location;
    ch
}

fn onoff(b: bool) -> String {
    if b { "Вкл".into() } else { "Выкл".into() }
}

fn runtime_pid() -> String {
    let base = std::env::var("XDG_RUNTIME_DIR").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/tmp".into());
    format!("{base}/n9-keyboard.pid")
}

fn pid_from_file() -> Option<i32> {
    let txt = std::fs::read_to_string(runtime_pid()).ok()?;
    txt.trim().parse().ok()
}

/// Живой экземпляр только при pid > 1: 0 — группа, 1 — init, отрицательный — тоже группа.
fn keyboard_running() -> bool {
    match pid_from_file() {
        Some(pid) if pid > 1 => Path::new(&format!("/proc/{pid}")).exists(),
        _ => false,
    }
}

fn apply_keyboard(on: bool) {
    if std::env::var_os("N9_DUMP").is_some() {
        return;
    }
    if on {
        if keyboard_running() {
            return;
        }
        let pid = runtime_pid();
        let script = format!("echo $$ > {pid:?}; exec n9-keyboard");
        crate::sys::spawn("sh", &["-c", &script]);
        return;
    }
    if let Some(pid) = pid_from_file() {
        if pid > 1 {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    let _ = std::fs::remove_file(runtime_pid());
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct EnvVar {
        key: &'static str,
        prev: Option<OsString>,
        _hold: crate::sys::EnvTestGuard,
    }

    impl EnvVar {
        fn set(key: &'static str, val: impl AsRef<std::ffi::OsStr>) -> Self {
            let _hold = crate::sys::EnvTestGuard::acquire();
            let prev = std::env::var_os(key);
            std::env::set_var(key, val);
            Self { key, prev, _hold }
        }
    }

    impl Drop for EnvVar {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    struct Tmp(std::path::PathBuf);

    impl Tmp {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let p = std::env::temp_dir().join(format!("n9-qs-extra-{}-{n}-{ns}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rotate_and_location_are_prefs() {
        let dir = Tmp::new();
        let _cfg = EnvVar::set("N9_CONFIG_DIR", &dir.0);
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        let specs = tiles(&s);
        let titles: Vec<_> = specs.iter().map(|t| (t.ord, t.title.as_str(), t.sub.as_str(), t.avail)).collect();
        assert_eq!(
            titles,
            vec![
                (11, "Кофеин", "Выкл", true),
                (12, "Раздача", "Выкл", true),
                (13, "Клавиатура", "Выкл", true),
                (14, "Автоповорот", "Выкл", true),
                (16, "Геопозиция", "Выкл", true),
            ]
        );
        assert!(specs.iter().all(|t| t.title.chars().count() <= 14 && t.title != "Недоступно" && t.sub != "Недоступно"));
        assert!(on_tap(&mut s, Tile::Rotate));
        assert!(on_tap(&mut s, Tile::Location));
        assert!(s.extra.rotate && s.extra.location);
        assert_eq!(crate::sys::read_pref("autorotate").trim(), "1");
        assert_eq!(crate::sys::read_pref("location").trim(), "1");
        assert!(crate::sys::pref_flag("autorotate") && crate::sys::pref_flag("location"));
        assert!(on_tap(&mut s, Tile::Rotate));
        assert!(on_tap(&mut s, Tile::Location));
        assert!(!s.extra.rotate && !s.extra.location);
        assert_eq!(crate::sys::read_pref("autorotate").trim(), "0");
        assert_eq!(crate::sys::read_pref("location").trim(), "0");
        assert!(!crate::sys::pref_flag("autorotate") && !crate::sys::pref_flag("location"));
        assert!(on_tap(&mut s, Tile::Rotate));
        assert!(on_tap(&mut s, Tile::Location));
        assert!(s.extra.rotate && s.extra.location);
        assert!(crate::sys::pref_flag("autorotate") && crate::sys::pref_flag("location"));
        assert_eq!(tiles(&s).len(), 5);
        assert!(tiles(&s).iter().all(|t| t.avail && t.sub != "Недоступно"));
        assert!(tiles(&s).iter().all(|t| t.title != "Экраны" && t.title != "Док-станция"));
        assert!(s.shade_tw.is_none());
        assert!(s.take_actions().is_empty());
    }

    #[test]
    fn keyboard_toggle_skipped_in_dump() {
        let _dump = EnvVar::set("N9_DUMP", "1");
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        assert!(on_tap(&mut s, Tile::Keyboard));
        assert!(s.extra.keyboard);
        assert_eq!(tiles(&s).iter().find(|t| t.id == Tile::Keyboard).map(|t| t.sub.as_str()), Some("Вкл"));
        assert!(on_tap(&mut s, Tile::Keyboard));
        assert!(!s.extra.keyboard);
        assert!(s.shade_tw.is_none());
        assert!(s.take_actions().is_empty());
    }

    #[test]
    fn caffeine_and_hotspot_keep_shade() {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        assert!(on_tap(&mut s, Tile::Caffeine));
        assert!(on_tap(&mut s, Tile::Hotspot));
        let acts = s.take_actions();
        assert!(matches!(acts.as_slice(), [Action::SetCaffeine(true), Action::SetHotspot(true)]));
        assert!(s.shade_tw.is_none());
        assert_eq!(tiles(&s).iter().find(|t| t.id == Tile::Caffeine).map(|t| t.sub.as_str()), Some("Вкл"));
        assert_eq!(tiles(&s).iter().find(|t| t.id == Tile::Hotspot).map(|t| t.sub.as_str()), Some("Вкл"));
        s.st.hotspot_ssid = "Note9".into();
        assert_eq!(tiles(&s).iter().find(|t| t.id == Tile::Hotspot).map(|t| t.sub.as_str()), Some("Note9"));
        s.st.hotspot = false;
        assert_eq!(tiles(&s).iter().find(|t| t.id == Tile::Hotspot).map(|t| t.sub.as_str()), Some("Выкл"));
    }

    #[test]
    fn keyboard_pid_ignores_init_and_groups() {
        let dir = Tmp::new();
        let _rt = EnvVar::set("XDG_RUNTIME_DIR", &dir.0);
        let _dump = EnvVar::set("N9_DUMP", "1");
        for bad in ["1\n", "0\n", "-5\n", "\n"] {
            std::fs::write(dir.0.join("n9-keyboard.pid"), bad).unwrap();
            assert!(!keyboard_running(), "{bad:?}");
        }
        let me = std::process::id();
        assert!(me > 1);
        std::fs::write(dir.0.join("n9-keyboard.pid"), format!("{me}\n")).unwrap();
        assert!(keyboard_running());
        assert!(runtime_pid().ends_with("/n9-keyboard.pid"));
        apply_keyboard(false);
        assert!(dir.0.join("n9-keyboard.pid").exists(), "N9_DUMP не должен гасить клавиатуру");
    }
}
