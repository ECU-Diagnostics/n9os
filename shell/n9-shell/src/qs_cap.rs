// КОНТРАКТ: tiles, on_tap, poll, torch_is_on.
// Плитки: снимок экрана (ord 6), запись экрана (7), фонарик (15). Всегда avail, без «Недоступно».
//
// Интегратору (фонарик): модуль brightness НЕ пишет. Включить или выключить вспышку —
// записать 0 либо значение до max_brightness (часто 128) в
// /sys/class/leds/white:flash/brightness. Здесь только crate::sys::read_torch / torch_present.
//
// Снимок: grim отдельным процессом. Уведомление — отдельно, не в одной shell-строке с grim:
// notify-send, если бинарь есть, иначе zbus Notify в своём потоке. Плюс локальный Notif в шторке.
// N9_DUMP: ничего не порождать (ни grim, ни wf-recorder, ни notify/busctl).
// Запись: старт только если процесс реально запущен; poll смотрит /proc. Стоп — SIGINT лишь при pid > 1.
// Нет wf-recorder — write_pref("screen-record", "want\n"), подпись «Нет рекордера», плитка живая.
use super::shade::{self, TileSpec};
use super::{Notif, Shell, Tile};
use std::path::Path;

#[derive(Default)]
pub(super) struct State {
    pub recording: bool,
    pub torch_hw: bool,
    pub shot_note: String,
}

pub(super) fn tiles(shell: &Shell) -> Vec<TileSpec> {
    let present = crate::sys::torch_present();
    let torch_on = torch_is_on();
    let rec = shell.cap.recording;
    vec![
        shade::spec(6, Tile::Screenshot, "view-fullscreen", "Снимок экрана", "Сохранить", false, true),
        shade::spec(
            7,
            Tile::Record,
            "camera-video",
            "Запись экрана",
            record_sub(rec, recorder_bin().is_some()),
            rec,
            true,
        ),
        shade::spec(
            15,
            Tile::Torch,
            if torch_on { "flashlight-on" } else { "flashlight-off" },
            "Фонарик",
            torch_sub(present, torch_on),
            torch_on,
            true,
        ),
    ]
}

pub(super) fn on_tap(shell: &mut Shell, id: Tile) -> bool {
    match id {
        Tile::Screenshot => {
            take_shot(shell);
            true
        }
        Tile::Record => {
            toggle_rec();
            true
        }
        Tile::Torch => {
            // Тап не переключатель: состояние плитки — только живое чтение sysfs при отрисовке.
            true
        }
        _ => false,
    }
}

pub(super) fn torch_is_on() -> bool {
    crate::sys::read_torch()
}

/// Источник правды для «идёт запись» — живой wf-recorder в /proc, не локальный оптимизм.
pub(super) fn poll(shell: &mut Shell) -> bool {
    let hw = crate::sys::torch_present();
    let rec = rec_pid_alive();
    let ch = hw != shell.cap.torch_hw || rec != shell.cap.recording;
    shell.cap.torch_hw = hw;
    shell.cap.recording = rec;
    ch
}

fn dump_mode() -> bool {
    std::env::var_os("N9_DUMP").is_some()
}

fn home_dir() -> String {
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() => h,
        _ => "/home/user".into(),
    }
}

/// `~/Pictures/Screenshots`, а если каталог создать нельзя — сам `$HOME`.
fn shots_dir() -> String {
    let home = home_dir();
    let nested = format!("{home}/Pictures/Screenshots");
    if std::fs::create_dir_all(&nested).is_ok() {
        nested
    } else {
        home
    }
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn unix_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn take_shot(shell: &mut Shell) {
    if dump_mode() {
        return;
    }
    let path = format!("{}/screenshot-{}.png", shots_dir(), unix_secs());
    // grim сам по себе: сбой Notify не должен отменять снимок.
    crate::sys::spawn("grim", &[&path]);
    push_shot_notif(shell);
    notify_saved();
    shell.cap.shot_note = path;
}

fn push_shot_notif(shell: &mut Shell) {
    let id = next_notif_id(&shell.notifs);
    shell.notifs.push(Notif {
        id,
        app: "Снимок экрана".into(),
        icon: "camera-photo".into(),
        summary: "Снимок экрана".into(),
        body: "Сохранено".into(),
        ts_ms: unix_ms(),
    });
}

fn next_notif_id(ns: &[Notif]) -> u32 {
    let mut id = ns.iter().map(|n| n.id).max().unwrap_or(0).saturating_add(1);
    if id == 0 {
        id = 1;
    }
    for _ in 0..ns.len().saturating_add(1) {
        if ns.iter().all(|n| n.id != id) {
            return id;
        }
        id = id.wrapping_add(1);
        if id == 0 {
            id = 1;
        }
    }
    1
}

fn notify_saved() {
    if dump_mode() {
        return;
    }
    if let Some(bin) = look_bin("notify-send") {
        crate::sys::spawn(&bin, &["-a", "n9-shell", "-i", "camera-photo", "Снимок экрана", "Сохранено"]);
        return;
    }
    std::thread::spawn(|| {
        if dump_mode() {
            return;
        }
        let Ok(conn) = zbus::blocking::Connection::session() else { return };
        let hints: std::collections::HashMap<&str, zbus::zvariant::Value> = std::collections::HashMap::new();
        let actions: Vec<&str> = Vec::new();
        let _ = conn.call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &("n9-shell", 0u32, "camera-photo", "Снимок экрана", "Сохранено", actions, hints, 4000i32),
        );
    });
}

fn torch_sub(present: bool, on: bool) -> &'static str {
    if !present {
        "Нет вспышки"
    } else if on {
        "Вкл"
    } else {
        "Выкл"
    }
}

fn record_sub(recording: bool, have_bin: bool) -> &'static str {
    if recording {
        "Идёт запись"
    } else if have_bin {
        "Готово"
    } else {
        "Нет рекордера"
    }
}

fn look_bin(name: &str) -> Option<String> {
    for dir in ["/usr/bin", "/usr/local/bin"] {
        let p = format!("{dir}/{name}");
        if Path::new(&p).is_file() {
            return Some(p);
        }
    }
    let path = std::env::var("PATH").ok()?;
    path.split(':')
        .filter(|d| !d.is_empty())
        .map(|d| format!("{d}/{name}"))
        .find(|p| Path::new(p).is_file())
}

fn recorder_bin() -> Option<String> {
    look_bin("wf-recorder")
}

fn runtime_base() -> String {
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(b) if !b.is_empty() => b,
        _ => "/tmp".into(),
    }
}

fn pid_file() -> String {
    format!("{}/n9-wf-recorder.pid", runtime_base())
}

fn parse_pid(txt: &str) -> Option<i32> {
    let pid = txt.trim().parse::<i32>().ok()?;
    (pid > 1).then_some(pid)
}

fn read_rec_pid() -> Option<i32> {
    let txt = std::fs::read_to_string(pid_file()).ok()?;
    parse_pid(&txt)
}

/// argv0 после exec — сам wf-recorder. Чужой pid (в том числе init и этот процесс) не считаем записью.
fn cmdline_is_recorder(raw: &[u8]) -> bool {
    if raw.is_empty() {
        return false;
    }
    let text = String::from_utf8_lossy(raw);
    let argv0 = text.split('\0').next().unwrap_or("");
    argv0.rsplit('/').next().unwrap_or(argv0) == "wf-recorder"
}

fn proc_is_recorder(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    cmdline_is_recorder(&raw)
}

fn rec_pid_alive() -> bool {
    match read_rec_pid() {
        Some(pid) => proc_is_recorder(pid),
        None => false,
    }
}

/// SIGINT только живому wf-recorder. pid ≤ 1 не сигналим никогда (0 — группа, 1 — init).
fn signal_stop(pid: i32) -> bool {
    if pid <= 1 || !proc_is_recorder(pid) {
        return false;
    }
    unsafe { libc::kill(pid, libc::SIGINT) == 0 }
}

fn save_record_want() -> bool {
    crate::sys::write_pref("screen-record", "want\n")
}

enum RecAct {
    Stop,
    Want,
    Start,
}

fn rec_act(alive: bool, have_bin: bool) -> RecAct {
    if alive {
        RecAct::Stop
    } else if have_bin {
        RecAct::Start
    } else {
        RecAct::Want
    }
}

fn toggle_rec() {
    if dump_mode() {
        return;
    }
    match rec_act(rec_pid_alive(), recorder_bin().is_some()) {
        RecAct::Stop => {
            if let Some(pid) = read_rec_pid() {
                let _ = signal_stop(pid);
            }
        }
        RecAct::Want => {
            let _ = save_record_want();
        }
        RecAct::Start => {
            if let Some(bin) = recorder_bin() {
                start_recorder(&bin);
            } else {
                let _ = save_record_want();
            }
        }
    }
}

fn start_recorder(bin: &str) {
    if dump_mode() {
        return;
    }
    let out = format!("{}/record-{}.mp4", shots_dir(), unix_secs());
    let pid = pid_file();
    // echo $$ затем exec: в pid-файле оказывается pid самого wf-recorder, не оболочки.
    let script = format!("echo $$ > {} && exec {} -f {}", sh_quote(&pid), sh_quote(bin), sh_quote(&out));
    crate::sys::spawn("sh", &["-c", &script]);
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::super::{Notif, Shell, Tile};
    use super::{
        cmdline_is_recorder, on_tap, parse_pid, poll, proc_is_recorder, push_shot_notif, rec_act, rec_pid_alive, record_sub,
        recorder_bin, save_record_want, sh_quote, shots_dir, signal_stop, tiles, torch_sub, RecAct,
    };

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
        L.lock().unwrap_or_else(|e| e.into_inner())
    }

    struct EnvGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
        _hold: crate::sys::EnvTestGuard,
    }

    impl EnvGuard {
        fn set(key: &'static str, val: impl AsRef<std::ffi::OsStr>) -> Self {
            let _hold = crate::sys::EnvTestGuard::acquire();
            let prev = std::env::var_os(key);
            env_set(key, val.as_ref());
            Self { key, prev, _hold }
        }

        fn clear(key: &'static str) -> Self {
            let _hold = crate::sys::EnvTestGuard::acquire();
            let prev = std::env::var_os(key);
            env_unset(key);
            Self { key, prev, _hold }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => env_set(self.key, &v),
                None => env_unset(self.key),
            }
        }
    }

    #[allow(unused_unsafe)]
    fn env_set(key: &str, val: &std::ffi::OsStr) {
        unsafe { std::env::set_var(key, val) }
    }

    #[allow(unused_unsafe)]
    fn env_unset(key: &str) {
        unsafe { std::env::remove_var(key) }
    }

    struct Tmp(std::path::PathBuf);

    impl Tmp {
        fn new(name: &str) -> Self {
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let p = std::env::temp_dir().join(format!("n9-cap-{name}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn shell() -> Shell {
        Shell::new(vec![], &crate::apps::Config::default())
    }

    fn tile_sub(s: &Shell, id: Tile) -> String {
        tiles(s).into_iter().find(|t| t.id == id).unwrap().sub
    }

    #[test]
    fn tiles_contract() {
        let s = shell();
        let t = tiles(&s);
        assert_eq!(t.len(), 3);
        assert!(t.iter().all(|x| x.avail));
        assert!(t.iter().all(|x| !x.title.contains("Недоступно") && !x.sub.contains("Недоступно")));
        let shot = t.iter().find(|x| x.id == Tile::Screenshot).unwrap();
        assert_eq!(shot.ord, 6);
        assert_eq!(shot.title, "Снимок экрана");
        assert!(!shot.on);
        let rec = t.iter().find(|x| x.id == Tile::Record).unwrap();
        assert_eq!(rec.ord, 7);
        assert_eq!(rec.sub, record_sub(false, recorder_bin().is_some()));
        assert!(!rec.on);
        let torch = t.iter().find(|x| x.id == Tile::Torch).unwrap();
        assert_eq!(torch.ord, 15);
        assert_eq!(torch.title, "Фонарик");
        let present = crate::sys::torch_present();
        let on = crate::sys::read_torch();
        assert_eq!(torch.sub, torch_sub(present, on));
        assert_eq!(torch.on, on);
    }

    #[test]
    fn tile_titles_fit() {
        let titles: Vec<String> = tiles(&shell()).into_iter().map(|t| t.title).collect();
        assert_eq!(titles, ["Снимок экрана".to_string(), "Запись экрана".to_string(), "Фонарик".to_string()]);
        for title in &titles {
            assert!(title.chars().count() <= 14, "{title}");
            assert!(!title.contains("Недоступно"), "{title}");
            assert!(!title.contains("Record"), "{title}");
            assert!(!title.contains("On"), "{title}");
            assert!(!title.contains("Off"), "{title}");
        }
    }

    #[test]
    fn labels_cover_live_states() {
        assert_eq!(torch_sub(false, false), "Нет вспышки");
        assert_eq!(torch_sub(false, true), "Нет вспышки");
        assert_eq!(torch_sub(true, true), "Вкл");
        assert_eq!(torch_sub(true, false), "Выкл");
        assert_eq!(record_sub(true, false), "Идёт запись");
        assert_eq!(record_sub(true, true), "Идёт запись");
        assert_eq!(record_sub(false, true), "Готово");
        assert_eq!(record_sub(false, false), "Нет рекордера");
        assert!(matches!(rec_act(true, false), RecAct::Stop));
        assert!(matches!(rec_act(true, true), RecAct::Stop));
        assert!(matches!(rec_act(false, true), RecAct::Start));
        assert!(matches!(rec_act(false, false), RecAct::Want));
    }

    #[test]
    fn dump_shot_and_record_spawn_nothing() {
        let _lock = env_lock();
        let prev = std::env::var_os("N9_DUMP");
        let cfg = Tmp::new("dump-cfg");
        let rt = Tmp::new("dump-rt");
        {
            let _cfg = EnvGuard::set("N9_CONFIG_DIR", &cfg.0);
            let _rt = EnvGuard::set("XDG_RUNTIME_DIR", &rt.0);
            let _dump = EnvGuard::set("N9_DUMP", "/tmp/n9-cap-dump.png");
            std::fs::write(rt.0.join("n9-wf-recorder.pid"), format!("{}\n", std::process::id())).unwrap();
            let mut s = shell();
            s.notifs.push(Notif { id: 1, app: "Почта".into(), icon: String::new(), summary: "s".into(), body: "b".into(), ts_ms: 1 });
            let dirty = s.dirty;
            assert!(on_tap(&mut s, Tile::Screenshot));
            assert_eq!(s.notifs.len(), 1);
            assert_eq!(s.notifs[0].id, 1);
            assert!(s.shade_tw.is_none());
            assert_eq!(s.dirty, dirty);
            assert!(s.cap.shot_note.is_empty());
            assert!(on_tap(&mut s, Tile::Record));
            assert!(!s.cap.recording);
            assert!(!cfg.0.join("screen-record").exists());
            assert!(!rt.0.join("record").exists());
            assert!(on_tap(&mut s, Tile::Torch));
            assert!(s.take_actions().is_empty());
            assert_eq!(tile_sub(&s, Tile::Torch), torch_sub(crate::sys::torch_present(), crate::sys::read_torch()));
            // pid файла — этот тест, не wf-recorder: процесс обязан остаться живым.
            assert!(std::path::Path::new(&format!("/proc/{}", std::process::id())).is_dir());
        }
        assert_eq!(std::env::var_os("N9_DUMP"), prev);
    }

    #[test]
    fn local_notif_id_does_not_collide() {
        let mut s = shell();
        s.notifs.push(Notif { id: 1, app: "Почта".into(), icon: String::new(), summary: "s".into(), body: "b".into(), ts_ms: 1 });
        s.notifs.push(Notif { id: u32::MAX, app: "Часы".into(), icon: String::new(), summary: "s".into(), body: "b".into(), ts_ms: 2 });
        push_shot_notif(&mut s);
        let n = s.notifs.last().unwrap();
        assert_eq!(n.summary, "Снимок экрана");
        assert_eq!(n.body, "Сохранено");
        assert_eq!(n.app, "Снимок экрана");
        assert_eq!(n.icon, "camera-photo");
        assert!(n.ts_ms >= 0);
        assert!(s.notifs.iter().filter(|x| x.id == n.id).count() == 1);
        assert_ne!(n.id, 1);
        assert_ne!(n.id, u32::MAX);
        push_shot_notif(&mut s);
        let a = s.notifs[s.notifs.len() - 2].id;
        let b = s.notifs[s.notifs.len() - 1].id;
        assert_ne!(a, b);
    }

    #[test]
    fn pid_le_one_is_not_our_recorder() {
        assert_eq!(parse_pid("0"), None);
        assert_eq!(parse_pid("1\n"), None);
        assert_eq!(parse_pid("-5"), None);
        assert_eq!(parse_pid(""), None);
        assert_eq!(parse_pid("нет"), None);
        assert_eq!(parse_pid(" 42\n"), Some(42));
        assert!(!signal_stop(0));
        assert!(!signal_stop(1));
        assert!(!signal_stop(-1));
        let me = std::process::id() as i32;
        if me > 1 {
            assert!(!proc_is_recorder(me));
            assert!(!signal_stop(me));
        }
        assert!(!cmdline_is_recorder(b""));
        assert!(!cmdline_is_recorder(b"/bin/sh\0-c\0exec wf-recorder\0"));
        assert!(cmdline_is_recorder(b"/usr/bin/wf-recorder\0-f\0out.mp4\0"));
        assert!(cmdline_is_recorder(b"wf-recorder\0"));
        assert!(!cmdline_is_recorder(b"/tmp/wf-recorder-helper\0"));
    }

    #[test]
    fn poll_follows_proc_not_stale_flag() {
        let _lock = env_lock();
        let rt = Tmp::new("poll");
        let _rt = EnvGuard::set("XDG_RUNTIME_DIR", &rt.0);
        std::fs::write(rt.0.join("n9-wf-recorder.pid"), "1\n").unwrap();
        let mut s = shell();
        s.cap.recording = true;
        assert!(poll(&mut s));
        assert!(!s.cap.recording);
        assert_eq!(s.cap.torch_hw, crate::sys::torch_present());
        assert!(!poll(&mut s));
        std::fs::write(rt.0.join("n9-wf-recorder.pid"), format!("{}\n", std::process::id())).unwrap();
        s.cap.recording = true;
        assert!(poll(&mut s));
        assert!(!s.cap.recording);
        let _ = std::fs::remove_file(rt.0.join("n9-wf-recorder.pid"));
        assert!(!rec_pid_alive());
    }

    #[test]
    fn shots_dir_nested_or_home() {
        let _lock = env_lock();
        let home = Tmp::new("home");
        {
            let _h = EnvGuard::set("HOME", &home.0);
            let dir = shots_dir();
            assert_eq!(dir, format!("{}/Pictures/Screenshots", home.0.display()));
            assert!(std::path::Path::new(&dir).is_dir());
        }
        let file_home = Tmp::new("filehome");
        let marker = file_home.0.join("notdir");
        std::fs::write(&marker, b"x").unwrap();
        let _h = EnvGuard::set("HOME", &marker);
        assert_eq!(shots_dir(), marker.display().to_string());
    }

    #[test]
    fn want_pref_exact_body() {
        let _lock = env_lock();
        let cfg = Tmp::new("pref");
        let _cfg = EnvGuard::set("N9_CONFIG_DIR", &cfg.0);
        assert!(save_record_want());
        assert_eq!(std::fs::read_to_string(cfg.0.join("screen-record")).unwrap(), "want\n");
    }

    #[test]
    fn absent_recorder_requests_without_marking_on() {
        if recorder_bin().is_some() {
            return;
        }
        let _lock = env_lock();
        let cfg = Tmp::new("want");
        let rt = Tmp::new("want-rt");
        let _cfg = EnvGuard::set("N9_CONFIG_DIR", &cfg.0);
        let _rt = EnvGuard::set("XDG_RUNTIME_DIR", &rt.0);
        let _dump = EnvGuard::clear("N9_DUMP");
        let mut s = shell();
        assert!(on_tap(&mut s, Tile::Record));
        assert!(!s.cap.recording);
        assert_eq!(std::fs::read_to_string(cfg.0.join("screen-record")).unwrap(), "want\n");
        assert_eq!(tile_sub(&s, Tile::Record), "Нет рекордера");
        let rec = tiles(&s).into_iter().find(|t| t.id == Tile::Record).unwrap();
        assert!(rec.avail);
        assert!(!rec.on);
        assert!(!rt.0.join("n9-wf-recorder.pid").exists());
    }

    #[test]
    fn shell_quote_keeps_spaces_and_quotes() {
        assert_eq!(sh_quote("/home/user/My Shots/a.png"), "'/home/user/My Shots/a.png'");
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn unknown_tile_is_not_ours() {
        let mut s = shell();
        assert!(!on_tap(&mut s, Tile::Na(0)));
        assert!(s.notifs.is_empty());
    }
}
