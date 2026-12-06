// КОНТРАКТ: tiles, on_tap, poll, toggle_bt, cycle_sound, toggle_saver.
// Плитки: Bluetooth (ord 2), Звук (4), Батарея (5), OTG (17, только если есть порт Type-C).
// Короткое нажатие Bluetooth обрабатывает qs_menu (здесь toggle_bt).
// Звук: цикл «со звуком / вибро / без звука». Батарея: режим экономии, подпись с процентом.
// poll возвращает true только если mode или saver реально сменились.
// Длинное нажатие — sound / battery (shade::page_for). Не трогать n9-callaudiod и ModemManager.
use super::shade::{self, TileSpec};
use super::{Action, Shell, Tile};

/// 0 звук, 1 вибро, 2 без звука.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum SoundMode {
    Ring = 0,
    Vibrate = 1,
    Silent = 2,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct State {
    pub mode: SoundMode,
    pub saver: bool,
    /// OTG: None — порта нет (плитку не показываем), Some(true) — dual (хост при переходнике).
    pub otg: Option<bool>,
    /// Выбор владельца из ~/.config/n9/otg уже вернули в порт в этой сессии
    /// (ядро после каждой загрузки ставит dual).
    pub otg_restored: bool,
}

impl Default for State {
    fn default() -> Self {
        Self { mode: SoundMode::Ring, saver: false, otg: None, otg_restored: false }
    }
}

pub(super) fn tiles(shell: &Shell) -> Vec<TileSpec> {
    let st = &shell.st;
    let bt_sub = if !st.bt {
        "Выкл".into()
    } else if st.bt_dev.is_empty() {
        "Вкл".into()
    } else {
        st.bt_dev.clone()
    };
    let (snd_icon, snd_sub, snd_on) = match shell.dev.mode {
        SoundMode::Ring => {
            let pct = (st.volume * 100.0).round() as i32;
            ("audio-volume-high", format!("{pct}%"), false)
        }
        SoundMode::Vibrate => ("audio-volume-muted", "Вибро".into(), true),
        SoundMode::Silent => ("audio-volume-muted", "Без звука".into(), true),
    };
    let bat_sub = if st.battery >= 0 {
        if shell.dev.saver {
            let pct = st.battery;
            format!("{pct}% экон.")
        } else {
            format!("{}%", st.battery)
        }
    } else if shell.dev.saver {
        "Экон.".into()
    } else {
        "—".into()
    };
    let bat_icon = if st.charging { "battery-100-charging" } else { "battery-100" };
    let mut v = vec![
        shade::spec(2, Tile::Bt, "network-bluetooth-activated", "Bluetooth", bt_sub, st.bt, true),
        shade::spec(4, Tile::Sound, snd_icon, "Звук", snd_sub, snd_on, true),
        shade::spec(5, Tile::Battery, bat_icon, "Батарея", bat_sub, shell.dev.saver, true),
    ];
    if let Some(on) = shell.dev.otg {
        let sub = if on { "Вкл" } else { "Только заряд" };
        v.push(shade::spec(17, Tile::Otg, "drive-removable-media-usb", "OTG", sub, on, true));
    }
    v
}

pub(super) fn on_tap(shell: &mut Shell, id: Tile) -> bool {
    match id {
        Tile::Sound => {
            cycle_sound(shell);
            true
        }
        Tile::Battery => {
            toggle_saver(shell);
            true
        }
        Tile::Otg => {
            toggle_otg(shell);
            true
        }
        _ => false,
    }
}

pub(super) fn toggle_bt(shell: &mut Shell) {
    shell.st.bt = !shell.st.bt;
    if shell.st.bt {
        // Включение радио снимает режим полёта, wifi/wwan не поднимает.
        shell.net.airplane = false;
    } else {
        shell.st.bt_dev.clear();
    }
    shell.actions.push(Action::SetBt(shell.st.bt));
}

pub(super) fn cycle_sound(shell: &mut Shell) {
    shell.dev.mode = match shell.dev.mode {
        SoundMode::Ring => SoundMode::Vibrate,
        SoundMode::Vibrate => SoundMode::Silent,
        SoundMode::Silent => SoundMode::Ring,
    };
    // Уход из Ring и возврат в Ring: один ToggleMute. Вибро → без звука уже muted,
    // повторный toggle переключил бы wpctl не в ту сторону.
    let mute = shell.dev.mode != SoundMode::Ring;
    if shell.st.muted != mute {
        shell.st.muted = mute;
        shell.actions.push(Action::ToggleMute);
    }
    let _ = crate::sys::write_pref("ringer", match shell.dev.mode {
        SoundMode::Ring => "ring\n",
        SoundMode::Vibrate => "vibrate\n",
        SoundMode::Silent => "silent\n",
    });
}

pub(super) fn toggle_saver(shell: &mut Shell) {
    shell.dev.saver = !shell.dev.saver;
    let _ = crate::sys::write_pref("battery-saver", if shell.dev.saver { "1\n" } else { "0\n" });
}

/// Порт Type-C: udev (90-n9-otg.rules) открывает port_type на запись всем, root не нужен.
const OTG_PORT: &str = "/sys/class/typec/port0/port_type";

/// «[dual] source sink» → Some(true); «dual source [sink]» → Some(false); нет файла → None.
fn parse_otg(txt: &str) -> Option<bool> {
    let sel = txt.split_whitespace().find(|w| w.starts_with('['))?;
    Some(sel != "[sink]")
}

fn read_otg() -> Option<bool> {
    if cfg!(test) {
        return None;
    }
    std::fs::read_to_string(OTG_PORT).ok().and_then(|t| parse_otg(&t))
}

pub(super) fn toggle_otg(shell: &mut Shell) {
    let Some(on) = shell.dev.otg else { return };
    let want = !on;
    if cfg!(test) || std::fs::write(OTG_PORT, if want { "dual" } else { "sink" }).is_ok() {
        shell.dev.otg = Some(want);
        let _ = crate::sys::write_pref("otg", if want { "on\n" } else { "off\n" });
    }
}

/// Сохранённый выбор: Some(true) «on», Some(false) «off», None — не выбирали (как решит ядро).
fn saved_otg() -> Option<bool> {
    match crate::sys::read_pref("otg").trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Вызвать при старте оболочки: порт сразу получает выбор владельца, не дожидаясь шторки.
pub fn restore_otg_at_start(shell: &mut Shell) {
    let actual = read_otg();
    shell.dev.otg = restore_otg(shell, actual);
}

/// Один раз за сессию вернуть порту выбор владельца, если ядро поставило другое.
fn restore_otg(shell: &mut Shell, actual: Option<bool>) -> Option<bool> {
    if shell.dev.otg_restored || actual.is_none() {
        return actual;
    }
    shell.dev.otg_restored = true;
    match saved_otg() {
        Some(want) if Some(want) != actual => {
            if cfg!(test) || std::fs::write(OTG_PORT, if want { "dual" } else { "sink" }).is_ok() {
                Some(want)
            } else {
                actual
            }
        }
        _ => actual,
    }
}

pub(super) fn poll(shell: &mut Shell) -> bool {
    let saver = crate::sys::pref_flag("battery-saver");
    let mode = ringer_mode(shell);
    let actual = if cfg!(test) { shell.dev.otg } else { read_otg() };
    let otg = restore_otg(shell, actual);
    let ch = saver != shell.dev.saver || mode != shell.dev.mode || otg != shell.dev.otg;
    shell.dev.saver = saver;
    shell.dev.mode = mode;
    shell.dev.otg = otg;
    ch
}

/// `ringer` с ring/vibrate/silent — источник. Файла нет и медиа заглушены: показать Silent,
/// но не чаще, чем режим реально сменился (сравнение делает poll).
fn ringer_mode(shell: &Shell) -> SoundMode {
    match crate::sys::read_pref("ringer").trim() {
        "vibrate" => SoundMode::Vibrate,
        "silent" => SoundMode::Silent,
        "ring" => SoundMode::Ring,
        _ => {
            let missing = !crate::sys::config_dir().join("ringer").is_file();
            if missing && shell.st.muted { SoundMode::Silent } else { shell.dev.mode }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn sh() -> Shell {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        s.st.volume = 0.4;
        s.st.battery = 78;
        s
    }

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    struct CfgGuard {
        prev: Option<std::ffi::OsString>,
        dir: std::path::PathBuf,
        _hold: crate::sys::EnvTestGuard,
    }

    fn set_config_dir(val: &std::ffi::OsStr) {
        // rustc ≥ 1.87: set_var unsafe; раньше функция была safe.
        #[allow(unused_unsafe)]
        unsafe {
            std::env::set_var("N9_CONFIG_DIR", val);
        }
    }

    fn clear_config_dir() {
        #[allow(unused_unsafe)]
        unsafe {
            std::env::remove_var("N9_CONFIG_DIR");
        }
    }

    impl CfgGuard {
        fn enter(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let _hold = crate::sys::EnvTestGuard::acquire();
            let prev = std::env::var_os("N9_CONFIG_DIR");
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("n9-qsdev-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            set_config_dir(dir.as_os_str());
            Self { prev, dir, _hold }
        }
    }

    impl Drop for CfgGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(p) => set_config_dir(&p),
                None => clear_config_dir(),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn mutes(s: &Shell) -> usize {
        s.actions.iter().filter(|a| matches!(a, Action::ToggleMute)).count()
    }

    #[test]
    fn sound_cycles_three_modes() {
        let _lock = env_lock();
        let _cfg = CfgGuard::enter("sound");
        let mut s = sh();
        assert!(!on_tap(&mut s, Tile::Bt));
        assert!(on_tap(&mut s, Tile::Sound));
        assert_eq!(s.dev.mode, SoundMode::Vibrate);
        assert!(s.st.muted);
        assert_eq!(mutes(&s), 1);
        assert_eq!(crate::sys::read_pref("ringer").trim(), "vibrate");
        assert_eq!(tiles(&s).into_iter().find(|t| t.id == Tile::Sound).unwrap().sub, "Вибро");
        assert!(on_tap(&mut s, Tile::Sound));
        assert_eq!(s.dev.mode, SoundMode::Silent);
        assert!(s.st.muted);
        assert_eq!(mutes(&s), 1);
        assert_eq!(crate::sys::read_pref("ringer").trim(), "silent");
        assert!(on_tap(&mut s, Tile::Sound));
        assert_eq!(s.dev.mode, SoundMode::Ring);
        assert!(!s.st.muted);
        assert_eq!(mutes(&s), 2);
        assert_eq!(crate::sys::read_pref("ringer").trim(), "ring");
        assert_eq!(tiles(&s).into_iter().find(|t| t.id == Tile::Sound).unwrap().sub, "40%");
    }

    #[test]
    fn otg_tile_only_with_port_and_toggles() {
        assert_eq!(parse_otg("[dual] source sink\n"), Some(true));
        assert_eq!(parse_otg("dual source [sink]\n"), Some(false));
        assert_eq!(parse_otg("dual source sink"), None);
        let mut s = sh();
        assert!(tiles(&s).iter().all(|t| t.id != Tile::Otg), "без порта плитки нет");
        s.dev.otg = Some(false);
        let t = tiles(&s).into_iter().find(|t| t.id == Tile::Otg).unwrap();
        assert_eq!((t.on, t.sub.as_str()), (false, "Только заряд"));
        assert!(on_tap(&mut s, Tile::Otg));
        assert_eq!(s.dev.otg, Some(true));
        let t = tiles(&s).into_iter().find(|t| t.id == Tile::Otg).unwrap();
        assert_eq!((t.on, t.sub.as_str()), (true, "Вкл"));
    }

    #[test]
    fn otg_choice_restored_once_after_boot() {
        let _lock = env_lock();
        let _g = CfgGuard::enter("otg");
        let mut s = sh();
        assert!(crate::sys::write_pref("otg", "off\n"));
        // ядро после загрузки поставило dual
        assert_eq!(restore_otg(&mut s, Some(true)), Some(false));
        assert!(s.dev.otg_restored);
        // дальше владелец сам включил — второй раз не перебиваем
        assert_eq!(restore_otg(&mut s, Some(true)), Some(true));
        let mut s2 = sh();
        assert_eq!(restore_otg(&mut s2, None), None, "нет порта — ничего");
    }

    #[test]
    fn saver_toggles_without_closing() {
        let _lock = env_lock();
        let _cfg = CfgGuard::enter("saver");
        let mut s = sh();
        assert!(on_tap(&mut s, Tile::Battery));
        assert!(s.dev.saver && s.shade_tw.is_none());
        let label = tiles(&s).into_iter().find(|t| t.id == Tile::Battery).unwrap();
        assert_eq!(label.sub, "78% экон.");
        assert!(label.on);
        assert_eq!(crate::sys::read_pref("battery-saver").trim(), "1");
        assert!(on_tap(&mut s, Tile::Battery));
        assert!(!s.dev.saver && s.shade_tw.is_none());
        assert_eq!(crate::sys::read_pref("battery-saver").trim(), "0");
    }

    #[test]
    fn labels_ru_keep_known_icons() {
        let mut s = sh();
        let bt = tiles(&s).into_iter().find(|t| t.id == Tile::Bt).unwrap();
        assert_eq!(bt.sub, "Выкл");
        assert_eq!(bt.icon, "network-bluetooth-activated");
        s.st.bt = true;
        let bt = tiles(&s).into_iter().find(|t| t.id == Tile::Bt).unwrap();
        assert_eq!(bt.sub, "Вкл");
        s.st.bt_dev = "Buds".into();
        let bt = tiles(&s).into_iter().find(|t| t.id == Tile::Bt).unwrap();
        assert_eq!(bt.sub, "Buds");
        s.st.bt = false;
        assert_eq!(tiles(&s).into_iter().find(|t| t.id == Tile::Bt).unwrap().sub, "Выкл");
        let snd = tiles(&s).into_iter().find(|t| t.id == Tile::Sound).unwrap();
        assert_eq!(snd.sub, "40%");
        assert_eq!(snd.icon, "audio-volume-high");
        s.dev.mode = SoundMode::Vibrate;
        assert_eq!(tiles(&s).into_iter().find(|t| t.id == Tile::Sound).unwrap().icon, "audio-volume-muted");
        s.dev.mode = SoundMode::Silent;
        let snd = tiles(&s).into_iter().find(|t| t.id == Tile::Sound).unwrap();
        assert_eq!(snd.sub, "Без звука");
        assert_eq!(snd.icon, "audio-volume-muted");
        s.st.charging = true;
        assert_eq!(tiles(&s).into_iter().find(|t| t.id == Tile::Battery).unwrap().icon, "battery-100-charging");
        s.st.charging = false;
        s.dev.saver = true;
        let bat = tiles(&s).into_iter().find(|t| t.id == Tile::Battery).unwrap();
        assert_eq!(bat.icon, "battery-100");
        assert_eq!(bat.sub, "78% экон.");
        s.st.battery = -1;
        assert_eq!(tiles(&s).into_iter().find(|t| t.id == Tile::Battery).unwrap().sub, "Экон.");
        toggle_bt(&mut s);
        assert!(s.st.bt && s.actions.iter().any(|a| matches!(a, Action::SetBt(true))));
    }

    #[test]
    fn poll_dirties_only_on_change() {
        let _lock = env_lock();
        let _cfg = CfgGuard::enter("poll");
        let mut s = sh();
        s.st.muted = true;
        assert!(poll(&mut s));
        assert_eq!(s.dev.mode, SoundMode::Silent);
        assert!(!poll(&mut s));
        assert_eq!(s.dev.mode, SoundMode::Silent);

        assert!(crate::sys::write_pref("ringer", "ring\n"));
        assert!(poll(&mut s));
        assert_eq!(s.dev.mode, SoundMode::Ring);
        assert!(!poll(&mut s));
        assert_eq!(s.dev.mode, SoundMode::Ring);

        assert!(crate::sys::write_pref("ringer", "vibrate\n"));
        assert!(poll(&mut s));
        assert_eq!(s.dev.mode, SoundMode::Vibrate);
        assert!(!poll(&mut s));

        assert!(crate::sys::write_pref("ringer", "silent\n"));
        assert!(poll(&mut s));
        assert_eq!(s.dev.mode, SoundMode::Silent);
        assert!(!poll(&mut s));

        assert!(crate::sys::write_pref("battery-saver", "1\n"));
        assert!(poll(&mut s));
        assert!(s.dev.saver);
        assert!(!poll(&mut s));
        assert!(crate::sys::write_pref("battery-saver", "0\n"));
        assert!(poll(&mut s));
        assert!(!s.dev.saver);
        assert!(!poll(&mut s));
    }

    #[test]
    fn tile_titles_fit() {
        let titles: Vec<String> = tiles(&sh()).into_iter().map(|t| t.title).collect();
        assert_eq!(titles, ["Bluetooth".to_string(), "Звук".to_string(), "Батарея".to_string()]);
        for title in &titles {
            assert!(title.chars().count() <= 14, "{title}");
            assert!(!title.contains("Недоступно"), "{title}");
            assert!(!title.contains("Record"), "{title}");
            assert!(!title.contains("On"), "{title}");
            assert!(!title.contains("Off"), "{title}");
        }
    }
}
