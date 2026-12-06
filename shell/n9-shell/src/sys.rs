// Состояние телефона и действия. Только безопасные источники: nmcli, wpctl, bluetoothctl,
// /sys/class/{backlight,leds,power_supply} (атрибуты), /proc. Никакого debugfs.
use std::fs;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BL: &str = "/sys/class/backlight/backlight";
const TORCH: &str = "/sys/class/leds/white:flash";

#[derive(Clone, Default, PartialEq)]
pub struct Status {
    pub wifi: bool,
    pub wifi_ssid: String,
    pub wwan: bool,
    pub bt: bool,
    pub torch: bool,
    pub bright: f32, // 0..1
    pub volume: f32, // 0..1
    pub muted: bool,
    pub battery: i32,
    pub charging: bool,
    pub mem: String,
    pub uptime: String,
    pub operator: String,
    pub signal: i32,   // мобильная сеть 0..4
    pub wifi_sig: i32, // Wi-Fi 0..4
    pub bt_dev: String, // имя подключённого BT-устройства
    pub hotspot: bool,
    pub hotspot_ssid: String,
    pub dnd: bool, // n9-notifyd DoNotDisturb
    pub caffeine: bool, // logind idle-inhibitor n9-caffeine
}

const NOTIFYD: [&str; 3] = ["org.n9.Notifications1", "/org/n9/Notifications", "org.n9.Notifications1"];

fn rd(p: &str) -> String {
    fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn out(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

pub fn spawn(cmd: &str, args: &[&str]) {
    let _ = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

/// Полный опрос (всё сразу): первичное чтение без n9-sys и тесты.
pub fn read_status() -> Status {
    let mut s = Status::default();
    read_bar_spawned(&mut s);
    read_cheap(&mut s);
    read_extras(&mut s);
    s
}

/// Строка состояния без D-Bus: nmcli/bluetoothctl/mmcli (запасной путь, если n9-sys не поднялся).
fn read_bar_spawned(s: &mut Status) {
    let radio = out("nmcli", &["-t", "radio"]); // WIFI-HW:WIFI:WWAN-HW:WWAN
    let r: Vec<&str> = radio.trim().split(':').collect();
    s.wifi = r.get(1) == Some(&"enabled");
    s.wwan = r.get(3) == Some(&"enabled");
    s.wifi_ssid.clear();
    s.wifi_sig = 0;
    for l in out("nmcli", &["-t", "-f", "ACTIVE,SIGNAL,SSID", "dev", "wifi"]).lines() {
        if let Some(rest) = l.strip_prefix("yes:") {
            let (sig, ssid) = rest.split_once(':').unwrap_or(("0", ""));
            s.wifi_ssid = ssid.replace("\\:", ":");
            s.wifi_sig = (sig.parse::<i32>().unwrap_or(0) + 12) / 25;
            break;
        }
    }
    s.bt = out("bluetoothctl", &["show"]).contains("Powered: yes");
    s.bt_dev.clear();
    if s.bt {
        // "Device AA:BB:.. Имя"
        s.bt_dev = out("bluetoothctl", &["devices", "Connected"]).lines().next().map(|l| l.splitn(3, ' ').nth(2).unwrap_or("").to_string()).unwrap_or_default();
    }
    for l in out("mmcli", &["-m", "any", "-K"]).lines() {
        if l.starts_with("modem.3gpp.operator-name") {
            s.operator = crate::status_model::clean_operator(l.split(':').nth(1).unwrap_or(""));
        }
        if l.starts_with("modem.generic.signal-quality.value") {
            let q: i32 = l.split(':').nth(1).unwrap_or("").trim().parse().unwrap_or(0);
            s.signal = (q + 12) / 25;
        }
    }
}

/// Только файлы sysfs, без процессов: батарея.
fn read_cheap(s: &mut Status) {
    s.battery = rd("/sys/class/power_supply/pm6150-battery/capacity").parse().unwrap_or(-1);
    s.charging = rd("/sys/class/power_supply/pm6150-battery/status") == "Charging";
}

/// Поля, которые видны только в открытой шторке: читаем их, только пока она открыта (и один раз при старте).
/// Память и аптайм меняются постоянно — если читать их в простое, строка состояния перерисовывалась бы зря.
fn read_extras(s: &mut Status) {
    s.hotspot = false;
    s.hotspot_ssid.clear();
    for l in out("nmcli", &["-t", "-f", "NAME,TYPE", "con", "show", "--active"]).lines() {
        if l.starts_with("Hotspot:") && l.contains("wireless") {
            s.hotspot = true;
            s.hotspot_ssid = out("nmcli", &["-g", "802-11-wireless.ssid", "con", "show", "Hotspot"]).trim().to_string();
            break;
        }
    }
    s.dnd = out("busctl", &["--user", "get-property", NOTIFYD[0], NOTIFYD[1], NOTIFYD[2], "DoNotDisturb"]).contains("true");
    s.caffeine = out("systemd-inhibit", &["--list", "--no-legend"]).contains("n9-caffeine");
    s.torch = rd(&format!("{TORCH}/brightness")).parse::<i32>().unwrap_or(0) > 0;
    let max: f32 = rd(&format!("{BL}/max_brightness")).parse().unwrap_or(4095.0);
    s.bright = rd(&format!("{BL}/brightness")).parse::<f32>().unwrap_or(0.0) / max;
    let v = out("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]); // "Volume: 0.40 [MUTED]"
    s.volume = v.split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0.0);
    s.muted = v.contains("MUTED");
    let mi = rd("/proc/meminfo");
    let kb = |k: &str| -> f32 {
        mi.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|x| x.parse().ok())
            .unwrap_or(0.0)
    };
    s.mem = format!(
        "{:.1} / {:.1} ГБ",
        (kb("MemTotal:") - kb("MemAvailable:")) / 1048576.0,
        kb("MemTotal:") / 1048576.0
    );
    let up: f64 = rd("/proc/uptime").split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    s.uptime = format!("{} ч {:02} мин", (up / 3600.0) as u32, ((up % 3600.0) / 60.0) as u32);
}

/// Поля строки состояния из событий n9-sys (D-Bus NM/BlueZ/ModemManager, pactl subscribe).
fn apply_watch(s: &mut Status, w: &n9_sys::Status, audio: bool) {
    let lvl = |p: u8| (p as i32 + 12) / 25;
    if w.net.present {
        s.wifi = w.net.wifi_enabled;
        s.wwan = w.net.wwan_enabled;
        s.wifi_ssid = if w.net.wifi_connected { w.net.wifi_ssid.clone() } else { String::new() };
        s.wifi_sig = if w.net.wifi_connected { lvl(w.net.wifi_strength) } else { 0 };
    }
    s.bt = w.bt.present && w.bt.powered;
    s.bt_dev = if s.bt { w.bt.connected_name.clone() } else { String::new() };
    if w.modem.present {
        s.operator = crate::status_model::clean_operator(&w.modem.operator);
        s.signal = lvl(w.modem.signal);
    } else {
        s.operator.clear();
        s.signal = 0;
    }
    if audio {
        s.volume = w.audio.volume;
        s.muted = w.audio.muted;
    }
}

/// Шторка открыта: поля шторки (hotspot, DnD, кофеин, память…) дочитываем с таким шагом.
const EXTRAS_EVERY: Duration = Duration::from_secs(3);
/// Экран включён, шторка закрыта: батарея из sysfs с таким шагом.
const CHEAP_EVERY: Duration = Duration::from_secs(30);

/// Будильник потока статуса. Главный поток зовёт его, когда открылась или закрылась шторка
/// и когда включился или погас экран: поток спит без тайм-аута и сам этого не заметит.
pub struct StatusNudge {
    screen: Arc<AtomicBool>,
    efd: Arc<n9_sys::eventfd::EventFd>,
}

impl StatusNudge {
    /// Экран включился (сразу перечитать батарею и прочее) или погас (перестать опрашивать).
    pub fn screen(&self, on: bool) {
        self.screen.store(on, Ordering::Relaxed);
        self.efd.signal();
    }
    /// Шторка открылась или закрылась (флаг `fast` уже выставлен).
    pub fn shade(&self) {
        self.efd.signal();
    }
}

/// Сколько потоку статуса спать до следующего опроса; `None` — без тайм-аута
/// (будят только события n9-sys и `StatusNudge`). Погашенный экран не опрашиваем вовсе:
/// раньше поток просыпался раз в секунду всегда (аудит 07.12, п. 5).
fn status_wait(screen_on: bool, fast: bool, since_cheap: Duration, since_extras: Duration) -> Option<Duration> {
    if !screen_on {
        None
    } else if fast {
        Some(EXTRAS_EVERY.saturating_sub(since_extras))
    } else {
        Some(CHEAP_EVERY.saturating_sub(since_cheap))
    }
}

/// Ждать готовности любого из fd или тайм-аута (`None` — без тайм-аута).
fn wait_fds(fds: &[std::os::fd::RawFd], wait: Option<Duration>) {
    let mut p: Vec<libc::pollfd> = fds.iter().map(|&fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
    let ms = wait.map_or(-1, |d| d.as_millis().min(i32::MAX as u128) as i32);
    unsafe { libc::poll(p.as_mut_ptr(), p.len() as libc::nfds_t, ms) };
}

/// Фоновое состояние. Строка состояния — по событиям n9-sys (без процессов и таймеров).
/// Пока открыта шторка (fast) — раз в 3 с дочитываем поля шторки (hotspot, DnD, кофеин, память…).
/// Экран включён, шторка закрыта: раз в 30 с только батарея из sysfs; новые процессы не запускаются.
/// Экран погашен: таймера нет, события n9-sys копим без пробуждения главного потока; при
/// включении экрана (`StatusNudge::screen`) сразу перечитываем.
/// Если n9-sys не поднялся (нет системной шины), запасной путь: тот же шаг опроса, но без полей шторки.
/// wake вызывается только при реальном изменении и только при включённом экране.
pub fn start_poller(fast: Arc<AtomicBool>, wake: impl Fn() + Send + 'static) -> (Arc<Mutex<Status>>, StatusNudge) {
    let watcher = if std::env::var_os("N9_SYS_POLL").is_some() { None } else { n9_sys::Watcher::start(n9_sys::Config::default()).ok() };
    // события громкости n9-sys идут из `pactl subscribe`; нет pactl — громкость только из опроса шторки
    let audio_ok = watcher.is_some() && Command::new("pactl").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    let mut first = Status::default();
    match &watcher {
        Some(w) => apply_watch(&mut first, &w.snapshot(), audio_ok),
        None => read_bar_spawned(&mut first),
    }
    read_cheap(&mut first);
    read_extras(&mut first);
    let st = Arc::new(Mutex::new(first));
    let st2 = st.clone();
    let screen = Arc::new(AtomicBool::new(true));
    let efd = Arc::new(n9_sys::eventfd::EventFd::new().expect("eventfd"));
    let nudge = StatusNudge { screen: screen.clone(), efd: efd.clone() };
    std::thread::Builder::new()
        .name("n9-status".into())
        .spawn(move || {
            use std::os::fd::AsRawFd;
            let mut fds = vec![efd.as_raw_fd()];
            if let Some(w) = &watcher {
                fds.push(w.fd());
            }
            let mut cheap_at = std::time::Instant::now();
            let mut extras_at = cheap_at;
            let mut was_fast = false;
            let mut was_screen = true;
            loop {
                let on = screen.load(Ordering::Relaxed);
                let f = on && fast.load(Ordering::Relaxed);
                wait_fds(&fds, status_wait(on, f, cheap_at.elapsed(), extras_at.elapsed()));
                efd.clear();
                let ev = watcher.as_ref().and_then(|w| w.drain().map(|_| w.snapshot()));
                let on = screen.load(Ordering::Relaxed);
                let f = on && fast.load(Ordering::Relaxed);
                let mut s = st2.lock().unwrap().clone();
                if let Some(ws) = &ev {
                    apply_watch(&mut s, ws, audio_ok);
                }
                // шторка только что открылась — сразу свежие поля, дальше раз в 3 с
                if f && (!was_fast || extras_at.elapsed() >= EXTRAS_EVERY) {
                    if watcher.is_none() {
                        read_bar_spawned(&mut s);
                    }
                    read_cheap(&mut s);
                    read_extras(&mut s);
                    extras_at = std::time::Instant::now();
                    cheap_at = extras_at;
                } else if on && (!was_screen || cheap_at.elapsed() >= CHEAP_EVERY) {
                    // экран только что включился — батарея могла уйти за время сна
                    read_cheap(&mut s);
                    if watcher.is_none() {
                        read_bar_spawned(&mut s);
                    }
                    cheap_at = std::time::Instant::now();
                }
                was_fast = f;
                was_screen = on;
                let mut g = st2.lock().unwrap();
                if *g != s {
                    *g = s;
                    drop(g);
                    if on {
                        wake();
                    }
                }
            }
        })
        .ok();
    (st, nudge)
}

pub fn set_wifi(on: bool) {
    spawn("nmcli", &["radio", "wifi", if on { "on" } else { "off" }]);
}
pub fn set_wwan(on: bool) {
    spawn("nmcli", &["radio", "wwan", if on { "on" } else { "off" }]);
}
pub fn set_bt(on: bool) {
    spawn("bluetoothctl", &["power", if on { "on" } else { "off" }]);
}
/// Режим полёта: только nmcli radio + bluetoothctl. ModemManager не трогаем (disable модема ломает телефонию).
pub fn set_airplane(on: bool, wifi: bool, wwan: bool, bt: bool) {
    let (w, m, b) = if on { (false, false, false) } else { (wifi, wwan, bt) };
    set_wifi(w);
    set_wwan(m);
    set_bt(b);
}
pub fn set_hotspot(on: bool) {
    if on {
        spawn("sh", &["-c", "nmcli radio wifi on; sleep 1; nmcli device wifi hotspot"]);
    } else {
        spawn("nmcli", &["connection", "down", "Hotspot"]);
    }
}
pub fn set_dnd(on: bool) {
    spawn("busctl", &["--user", "set-property", NOTIFYD[0], NOTIFYD[1], NOTIFYD[2], "DoNotDisturb", "b", if on { "true" } else { "false" }]);
}
/// Кофеин: logind-inhibitor на idle (n9-powerd его учитывает); выключение — убить держатель.
pub fn set_caffeine(on: bool) {
    if on {
        spawn("systemd-inhibit", &["--what=idle", "--who=n9-caffeine", "--why=Кофеин", "sleep", "infinity"]);
    } else {
        spawn("pkill", &["-f", "who=n9-caffeine"]);
    }
}
/// Фонарик только читается. Запись `brightness` разрешена интегратору:
/// при наличии `/sys/class/leds/white:flash` записать `0` (выкл) или значение до `max_brightness` (обычно 128).
pub fn set_torch(_on: bool) {}

pub fn torch_present() -> bool {
    std::path::Path::new(&format!("{TORCH}/brightness")).is_file()
}

pub fn read_torch() -> bool {
    rd(&format!("{TORCH}/brightness")).parse::<i32>().unwrap_or(0) > 0
}

fn pref_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    static ENV_TEST_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Держит тесты, которые меняют переменные процесса, по одному.
/// Повторный захват с того же потока не ждёт (два guard в одном тесте).
pub struct EnvTestGuard {
    slot: Option<std::sync::MutexGuard<'static, ()>>,
}

impl EnvTestGuard {
    pub fn acquire() -> Self {
        let nested = ENV_TEST_DEPTH.with(|d| {
            let n = d.get();
            d.set(n + 1);
            n > 0
        });
        let slot = if nested {
            None
        } else {
            static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
            Some(L.lock().unwrap_or_else(|e| e.into_inner()))
        };
        Self { slot }
    }
}

impl Drop for EnvTestGuard {
    fn drop(&mut self) {
        ENV_TEST_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Каталог предпочтений шторки. Тесты задают `N9_CONFIG_DIR`.
pub fn config_dir() -> std::path::PathBuf {
    if let Ok(d) = std::env::var("N9_CONFIG_DIR") {
        return std::path::PathBuf::from(d);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    std::path::PathBuf::from(home).join(".config/n9")
}

pub fn read_pref(name: &str) -> String {
    let _g = pref_lock();
    fs::read_to_string(config_dir().join(name)).unwrap_or_default()
}

pub fn write_pref(name: &str, body: &str) -> bool {
    let _g = pref_lock();
    let dir = config_dir();
    if fs::create_dir_all(&dir).is_err() {
        return false;
    }
    fs::write(dir.join(name), body).is_ok()
}

pub fn pref_flag(name: &str) -> bool {
    let s = read_pref(name);
    s.lines().any(|l| {
        let t = l.trim();
        t == "1" || t.ends_with("true")
    })
}

fn logind_manager(method: &'static str) {
    std::thread::spawn(move || {
        let Ok(c) = n9_sys::dbusutil::system() else { return };
        let _ = c.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            method,
            &(false,),
        );
    });
}

fn logind_session(method: &'static str) {
    std::thread::spawn(move || {
        let Ok(c) = n9_sys::dbusutil::system() else { return };
        let _ = c.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            Some("org.freedesktop.login1.Session"),
            method,
            &(),
        );
    });
}

/// Выключение через logind. Вызывать только после подтверждения в шторке, никогда из тестов.
pub fn logind_poweroff() {
    logind_manager("PowerOff");
}
pub fn logind_reboot() {
    logind_manager("Reboot");
}
pub fn logind_logout() {
    logind_session("Terminate");
}
pub fn set_bright(v: f32) {
    let max: f32 = rd(&format!("{BL}/max_brightness")).parse().unwrap_or(4095.0);
    let raw = ((v.clamp(0.02, 1.0)) * max) as u32;
    let _ = fs::write(format!("{BL}/brightness"), raw.to_string());
}
/// Команды wpctl для записи громкости: при v > 0 сначала снять mute, затем уровень.
pub fn volume_cmds(v: f32) -> Vec<Vec<String>> {
    let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let mut cmds = vec![];
    if v > 0.0 {
        cmds.push(vec!["set-mute".to_string(), "@DEFAULT_AUDIO_SINK@".into(), "0".into()]);
    }
    cmds.push(vec!["set-volume".to_string(), "@DEFAULT_AUDIO_SINK@".into(), format!("{:.2}", v)]);
    cmds
}
pub fn set_volume(v: f32) {
    let cmds = volume_cmds(v);
    // Строго по порядку: снять mute, потом уровень.
    std::thread::spawn(move || {
        for a in cmds {
            let _ = Command::new("wpctl").args(&a).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    });
}
pub fn toggle_mute() {
    spawn("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
}

/// Запуск без .desktop-id (n9-settings, страницы настроек).
pub fn launch(exec: &str) {
    launch_as(exec, None);
}

/// Запуск приложения в СВОЁМ transient-scope `app-<id>-<n>.scope` (app.slice), как это делает KDE.
/// Раньше `setsid -f` оставлял процесс в cgroup `n9-shell.service`: память и CPU всех запущенных
/// приложений (dolphin, kweather, plasma-settings…) systemd записывал на оболочку — отсюда «2.5G memory peak,
/// 18min CPU» в журнале. Нет `systemd-run` или пользовательского менеджера — прежний путь.
pub fn launch_as(exec: &str, id: Option<&str>) {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let unit = scope_unit(id.unwrap_or_else(|| exec.split_whitespace().next().unwrap_or("app")), n);
    if has_systemd_run() {
        let args = scope_args(&unit, exec);
        let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        spawn("setsid", &a);
    } else {
        spawn("sh", &["-c", &format!("setsid -f {exec} >/dev/null 2>&1")]);
    }
}

/// Аргументы `setsid`: `-f systemd-run --user --scope … -- sh -c "exec <exec>"`. `-f` — systemd-run не наш потомок,
/// ждущий поток `spawn` завершается сразу, а не живёт всё время работы приложения.
pub fn scope_args(unit: &str, exec: &str) -> Vec<String> {
    let mut v: Vec<String> = ["-f", "systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=app.slice"].iter().map(|s| s.to_string()).collect();
    v.push(format!("--unit={unit}"));
    v.extend(["--", "sh", "-c"].iter().map(|s| s.to_string()));
    v.push(format!("exec {exec}"));
    v
}

/// `app-<id>-<hex>.scope`; в id только символы, допустимые в имени юнита (прочее — `_`), путь — basename.
pub fn scope_unit(id: &str, n: u64) -> String {
    let base = id.rsplit('/').next().unwrap_or(id);
    let base = base.strip_suffix(".desktop").unwrap_or(base);
    let mut clean: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':') { c } else { '_' }).collect();
    if clean.is_empty() {
        clean.push_str("app");
    }
    clean.truncate(120);
    format!("app-{clean}-{n:x}.scope")
}

fn has_systemd_run() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| {
        std::env::var_os("XDG_RUNTIME_DIR").is_some()
            && std::env::var("PATH").unwrap_or_default().split(':').any(|d| std::path::Path::new(d).join("systemd-run").is_file())
    })
}

pub fn clock() -> String {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    }
}

/// «Вс, 25 октября»
pub fn date_ru() -> String {
    const WD: [&str; 7] = ["Вс", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"];
    const MON: [&str; 12] = [
        "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря",
    ];
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{}, {} {}", WD[tm.tm_wday as usize % 7], tm.tm_mday, MON[tm.tm_mon as usize % 12])
    }
}

/// KWin: режим «показать рабочий стол» (сворачивает окна поверх нашего стола).
pub fn show_desktop(on: bool) {
    spawn("busctl", &["--user", "call", "org.kde.KWin", "/KWin", "org.kde.KWin", "showDesktop", "b", if on { "true" } else { "false" }]);
}
pub fn showing_desktop() -> bool {
    out("busctl", &["--user", "get-property", "org.kde.KWin", "/KWin", "org.kde.KWin", "showingDesktop"]).contains("true")
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[test]
    fn status_wait_sleeps_while_dark() {
        let s = Duration::from_secs;
        // экран погашен: без тайм-аута, что бы ни было со шторкой
        assert_eq!(status_wait(false, false, s(100), s(100)), None);
        assert_eq!(status_wait(false, true, s(100), s(100)), None);
        // шторка открыта: до следующего чтения полей шторки
        assert_eq!(status_wait(true, true, s(0), s(1)), Some(s(2)));
        assert_eq!(status_wait(true, true, s(0), s(5)), Some(s(0)));
        // экран включён, шторка закрыта: батарея раз в 30 с, а не раз в секунду
        assert_eq!(status_wait(true, false, s(10), s(0)), Some(s(20)));
        assert_eq!(status_wait(true, false, s(31), s(0)), Some(s(0)));
    }

    #[test]
    fn watch_maps_bar_and_keeps_shade_fields() {
        let mut s = Status { mem: "1.0 / 6.0 ГБ".into(), dnd: true, volume: 0.3, ..Default::default() };
        let mut w = n9_sys::Status::default();
        w.net = n9_sys::NetStatus { present: true, wifi_enabled: true, wifi_connected: true, wifi_ssid: "Дом".into(), wifi_strength: 80, ..Default::default() };
        w.bt = n9_sys::BtStatus { present: true, powered: true, connected_name: "Наушники".into(), ..Default::default() };
        w.modem.present = true;
        w.modem.operator = "Beeline".into();
        w.modem.signal = 49;
        w.audio = n9_sys::AudioStatus { volume: 0.7, muted: true };
        apply_watch(&mut s, &w, false);
        assert!(s.wifi && s.bt && !s.wwan);
        assert_eq!((s.wifi_ssid.as_str(), s.wifi_sig), ("Дом", 3));
        assert_eq!((s.operator.as_str(), s.signal), ("Beeline", 2));
        assert_eq!(s.bt_dev, "Наушники");
        // без событий звука громкость не трогаем; поля шторки — не из n9-sys
        assert_eq!((s.volume, s.muted, s.dnd, s.mem.as_str()), (0.3, false, true, "1.0 / 6.0 ГБ"));
        apply_watch(&mut s, &w, true);
        assert_eq!((s.volume, s.muted), (0.7, true));
        // Wi-Fi отключился, BT выключен: имя и уровень сбрасываются
        w.net.wifi_connected = false;
        w.bt.powered = false;
        apply_watch(&mut s, &w, true);
        assert_eq!((s.wifi_ssid.as_str(), s.wifi_sig, s.bt, s.bt_dev.as_str()), ("", 0, false, ""));
    }

    #[test]
    fn scope_unit_like_kde() {
        assert_eq!(scope_unit("org.kde.kweather", 0xab), "app-org.kde.kweather-ab.scope");
        assert_eq!(scope_unit("/usr/bin/foo", 1), "app-foo-1.scope");
        assert_eq!(scope_unit("my app$", 2), "app-my_app_-2.scope");
        assert_eq!(scope_unit("x.desktop", 3), "app-x-3.scope");
        assert_eq!(scope_unit("", 4), "app-app-4.scope");
        // дефис внутри id — разделитель экземпляра в имени scope, заменяем
        assert_eq!(scope_unit("org.kde.plasma-settings", 5), "app-org.kde.plasma_settings-5.scope");
    }

    #[test]
    fn scope_args_shape() {
        let a = scope_args("app-x-1.scope", "kweather --x");
        assert_eq!(a[0], "-f");
        assert_eq!(a[1], "systemd-run");
        assert!(a.contains(&"--scope".to_string()) && a.contains(&"--user".to_string()) && a.contains(&"--slice=app.slice".to_string()));
        assert!(a.contains(&"--unit=app-x-1.scope".to_string()));
        let dd = a.iter().position(|x| x == "--").unwrap();
        assert_eq!(&a[dd + 1..], &["sh", "-c", "exec kweather --x"]);
    }

    #[test]
    fn volume_write_unmutes_then_sets() {
        let c = volume_cmds(0.456);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0], ["set-mute", "@DEFAULT_AUDIO_SINK@", "0"]);
        assert_eq!(c[1], ["set-volume", "@DEFAULT_AUDIO_SINK@", "0.46"]);
        let z = volume_cmds(0.0);
        assert_eq!(z.len(), 1, "при нуле mute не снимаем");
        assert_eq!(z[0][2], "0.00");
        assert_eq!(volume_cmds(9.0)[1][2], "1.00");
        assert_eq!(volume_cmds(f32::NAN)[0][2], "0.00");
    }
}
