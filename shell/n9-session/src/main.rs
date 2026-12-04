//! n9-session — запуск сессии N9OS.
//!
//! Подкоманды:
//!   login   — точка входа для greetd: выбирает n9 или Plasma (файл режима + откат при падениях)
//!   run     — сама сессия n9: композитор -> сокет -> окружение -> n9-session.target -> проверка обязательных юнитов
//!   cond U  — для ExecCondition: код 1 (пропустить), если user-юнит U уже активен
//!   mark on|off NAME — маркер «служба работает» в $XDG_RUNTIME_DIR/n9/
//!   reap-plasma — погасить остатки Plasma (юниты plasma-*, KDE-сессионные демоны), телефонию не трогает
//!   handover — перевести KDE-телефонию с автозапуска Plasma на n9-kde-* (если нет звонка)
//!   status  — показать режим/флаги/падения
//!   reset   — сбросить падения и флаг аварийного отката

mod conf;
mod plasma;
mod state;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::fd::RawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use conf::{parse_conf, parse_env, Conf};
use plasma::{CallStatus, Handover};
use state::{
    give_up_line, is_crash, needs_restart, parse_mode, parse_times, should_fallback, Mode, REQUIRED_UNITS,
    RESTART_WAIT_MS,
};

const DEFAULT_PLASMA: &str = "/usr/local/bin/n9-plasma-session2";
const SOCKET_TIMEOUT: Duration = Duration::from_secs(15);

/// Переменные Plasma, которые остаются в долгоживущем user-менеджере (Linger=yes) после прошлой сессии.
const STALE_ENV: &[&str] = &[
    "KDE_FULL_SESSION", "KDE_SESSION_UID", "KDE_SESSION_VERSION", "KDE_APPLICATIONS_AS_SCOPE",
    "PLASMA_PLATFORM", "PLASMA_DEFAULT_SHELL", "PLASMA_INTEGRATION_USE_PORTAL", "KWIN_DRM_DEVICES",
    "KWIN_COMPOSE", "QT_QUICK_BACKEND", "LIBGL_ALWAYS_SOFTWARE", "SESSION_MANAGER", "ICEAUTHORITY",
    "SWAYSOCK", "XDG_MENU_PREFIX",
];

fn env_or(name: &str, def: &str) -> String {
    std::env::var(name).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| def.to_string())
}
fn state_dir() -> PathBuf {
    PathBuf::from(env_or("N9_STATE_DIR", "/var/lib/n9-session"))
}
fn mode_file() -> PathBuf {
    PathBuf::from(env_or("N9_MODE_FILE", "/etc/n9/session-mode"))
}
fn systemctl() -> String {
    env_or("N9_SYSTEMCTL", "systemctl")
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------- журнал

fn log(msg: &str) {
    let line = format!("n9-session[{}]: {}", std::process::id(), msg);
    eprintln!("{line}");
    let p = state_dir().join("session.log");
    if let Ok(md) = fs::metadata(&p) {
        if md.len() > 256 * 1024 {
            let _ = fs::rename(&p, state_dir().join("session.log.1"));
        }
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{} {}", now(), line);
    }
}

// ---------------------------------------------------------------- запуск процессов

/// Команда со снятой маской сигналов (мы блокируем SIGTERM/SIGCHLD ради signalfd).
fn command(prog: &str) -> Command {
    let mut c = Command::new(prog);
    unsafe {
        c.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    c
}

/// `systemctl --user ...`; ошибки только логируем, сессия не должна падать из-за systemctl.
fn sysctl(args: &[&str]) -> bool {
    let mut c = command(&systemctl());
    c.arg("--user").args(args).stdin(Stdio::null());
    match c.status() {
        Ok(s) if s.success() => true,
        Ok(s) => {
            log(&format!("systemctl --user {} -> {}", args.join(" "), s));
            false
        }
        Err(e) => {
            log(&format!("systemctl не запустился ({e})"));
            false
        }
    }
}

// ---------------------------------------------------------------- сигналы

struct Signals(RawFd);

impl Signals {
    fn new() -> Signals {
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD] {
                libc::sigaddset(&mut set, s);
            }
            libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            Signals(libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK))
        }
    }
    /// Ждёт до `timeout_ms` (-1 = бесконечно, без пробуждений вхолостую). Возвращает пришедшие сигналы.
    fn wait(&self, timeout_ms: i32) -> Vec<i32> {
        let mut pfd = libc::pollfd { fd: self.0, events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        let mut out = vec![];
        loop {
            let mut si: libc::signalfd_siginfo = unsafe { std::mem::zeroed() };
            let n = unsafe { libc::read(self.0, &mut si as *mut _ as *mut libc::c_void, std::mem::size_of_val(&si)) };
            if n != std::mem::size_of_val(&si) as isize {
                break;
            }
            out.push(si.ssi_signo as i32);
        }
        out
    }
}

fn is_term(s: i32) -> bool {
    matches!(s, libc::SIGTERM | libc::SIGINT | libc::SIGHUP)
}

// ---------------------------------------------------------------- файлы состояния

fn read_times(name: &str) -> Vec<u64> {
    fs::read_to_string(state_dir().join(name)).map(|s| parse_times(&s)).unwrap_or_default()
}
fn write_times(name: &str, t: &[u64]) {
    let _ = fs::create_dir_all(state_dir());
    let _ = fs::write(state_dir().join(name), state::format_times(t));
}
fn record_crash(at: u64) {
    let mut t = state::prune(&read_times("crashes"), at);
    t.push(at);
    write_times("crashes", &t);
    log(&format!("падение записано ({} за {} с)", t.len(), state::WINDOW_SECS));
}
fn clear_crashes() {
    let _ = fs::remove_file(state_dir().join("crashes"));
}
fn force_flag() -> PathBuf {
    state_dir().join("force-plasma")
}

// ---------------------------------------------------------------- login

/// Маркеры `$XDG_RUNTIME_DIR/n9/<имя>.active` не должны пережить свою службу: иначе Plasma-сторона
/// (ConditionPathExists=!маркер) пропустила бы запуск KDE-телефонии. Удаляем те, чья служба не активна.
fn clean_stale_markers() {
    let rt = env_or("XDG_RUNTIME_DIR", "");
    if rt.is_empty() {
        return;
    }
    let Ok(rd) = fs::read_dir(Path::new(&rt).join("n9")) else { return };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        let Some(stem) = n.strip_suffix(".active") else { continue };
        let unit = format!("n9-{stem}.service");
        let alive = Command::new(systemctl())
            .args(["--user", "is-active", "--quiet", &unit])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !alive {
            let _ = fs::remove_file(e.path());
            log(&format!("удалён устаревший маркер {n}"));
        }
    }
}

fn cmd_login() -> ExitCode {
    let _ = fs::create_dir_all(state_dir());
    let t = now();
    // Прошлый запуск не дошёл до чистого выхода (kill -9, паника) — считаем падением.
    let inflight = state_dir().join("inflight");
    if let Ok(s) = fs::read_to_string(&inflight) {
        let at = s.trim().parse().unwrap_or(t);
        let _ = fs::remove_file(&inflight);
        record_crash(at);
    }
    let mut mode = parse_mode(&fs::read_to_string(mode_file()).unwrap_or_default());
    if mode == Mode::N9 {
        if force_flag().exists() {
            log("флаг force-plasma стоит -> Plasma (сброс: n9-switch n9)");
            mode = Mode::Plasma;
        } else if should_fallback(&read_times("crashes"), t) {
            let _ = fs::write(force_flag(), format!("{t}\n3 падения n9-session за {} с\n", state::WINDOW_SECS));
            log("3 падения за 2 минуты -> автоматический откат на Plasma");
            mode = Mode::Plasma;
        }
    }
    match mode {
        Mode::N9 => cmd_run(),
        Mode::Plasma => {
            // Остатки n9-служб (если прошлый run убили жёстко) в Plasma не нужны.
            let _ = Command::new(systemctl()).args(["--user", "stop", "n9-session.target"]).status();
            clean_stale_markers();
            if remove_detach_dropins() {
                let _ = Command::new(systemctl()).args(["--user", "daemon-reload"]).status();
            }
            let p = env_or("N9_PLASMA_SESSION", DEFAULT_PLASMA);
            log(&format!("запуск Plasma: {p}"));
            let err = Command::new(&p).exec();
            log(&format!("не удалось запустить {p}: {err}"));
            ExitCode::from(127)
        }
    }
}

// ---------------------------------------------------------------- run

fn snapshot_sockets(dir: &Path) -> BTreeMap<String, (u64, i64, i64)> {
    let mut m = BTreeMap::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("wayland-") && !n.ends_with(".lock") {
                if let Ok(md) = e.metadata() {
                    m.insert(n, (md.ino(), md.mtime(), md.mtime_nsec()));
                }
            }
        }
    }
    m
}

fn find_new_socket(dir: &Path, before: &BTreeMap<String, (u64, i64, i64)>) -> Option<String> {
    for (n, v) in snapshot_sockets(dir) {
        if before.get(&n) != Some(&v) && UnixStream::connect(dir.join(&n)).is_ok() {
            return Some(n);
        }
    }
    None
}

fn terminate(child: &mut Child, sig: &Signals) {
    let pid = child.id() as i32;
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        sig.wait(100);
    }
    log("композитор не вышел за 5 с -> SIGKILL");
    let _ = child.kill();
    let _ = child.wait();
}

fn find_comp(c: &Conf) -> Option<String> {
    if Path::new(&c.comp).exists() {
        return Some(c.comp.clone());
    }
    let alt = "/usr/local/bin/n9-comp";
    Path::new(alt).exists().then(|| alt.to_string())
}

fn stop_all(started_units: &[&str]) {
    sysctl(&["stop", "n9-session.target"]);
    // Свои n9-dialer/n9-sms гасим вместе с сессией. KDE-телефонию (n9-kde-*) не трогаем:
    // PartOf с цели снят, звонок должен пережить падение композитора.
    // ModemManager, n9-callaudiod, pipewire, wireplumber сюда не входят.
    for u in started_units {
        if u.starts_with("n9-kde-") {
            continue;
        }
        sysctl(&["stop", u]);
    }
}

fn unit_active(unit: &str) -> bool {
    command(&systemctl())
        .args(["--user", "is-active", "--quiet", unit])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        || unit_transient(unit)
}

/// Юниты user-менеджера устарели (или это неясно) и нужен `daemon-reload`.
fn units_stale() -> bool {
    let mut units: Vec<&str> = state::REQUIRED_UNITS.to_vec();
    units.push("n9-session.target");
    let out = command(&systemctl())
        .args(["--user", "show", "-p", "LoadState", "-p", "NeedDaemonReload"])
        .args(&units)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => state::reload_needed(&String::from_utf8_lossy(&o.stdout), units.len()),
        _ => true,
    }
}

/// Юнит ещё поднимается (очередь `start` от цели, Type=dbus ждёт имя, auto-restart):
/// `is-active` уже не 0, но `restart` такой юнит только убьёт посреди старта.
fn unit_transient(unit: &str) -> bool {
    let out = command(&systemctl())
        .args(["--user", "show", "-p", "ActiveState", "-p", "Job", unit])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => state::show_is_transient(&String::from_utf8_lossy(&o.stdout)),
        _ => false,
    }
}

enum Boot {
    /// Обязательные службы проверены, можно в основной цикл.
    Ready,
    /// SIGTERM/SIGINT/SIGHUP во время проверки — штатный выход.
    Term,
    /// Композитор умер, пока проверяли службы.
    CompGone,
}

/// Ждёт signalfd не дольше `timeout_ms`. Завершение или смерть композитора прерывают проверку.
fn boot_interrupt(sig: &Signals, comp: &mut Child, timeout_ms: i32) -> Option<Boot> {
    let sigs = sig.wait(timeout_ms);
    if sigs.iter().copied().any(is_term) {
        return Some(Boot::Term);
    }
    match comp.try_wait() {
        Ok(Some(_)) => Some(Boot::CompGone),
        _ => None,
    }
}

fn log_unit_outcome(probes: &[(&str, bool, u32)], gave_up: &[bool]) {
    for (i, (name, active, attempts)) in probes.iter().enumerate() {
        if *active {
            log(&format!("служба {name}: активна"));
        } else if !gave_up.get(i).copied().unwrap_or(false) {
            if let Some(line) = give_up_line(name, *active, *attempts) {
                log(&line);
            } else {
                log(&format!("служба {name}: не поднялась после {attempts} попыток"));
            }
        }
    }
}

/// Один проход `is-active --quiet` по обязательным юнитам цели.
/// Все active — строки в журнал и сразу возврат, без паузы.
/// Иначе не больше двух `restart` на юнит; между попытками `sig.wait(400)`.
/// Необязательные и телефонные юниты не опрашиваются и не рестартуются.
fn ensure_required(sig: &Signals, comp: &mut Child) -> Boot {
    let mut attempts = vec![0u32; REQUIRED_UNITS.len()];
    let mut gave_up = vec![false; REQUIRED_UNITS.len()];
    loop {
        let probes: Vec<(&str, bool, u32)> = REQUIRED_UNITS
            .iter()
            .enumerate()
            .map(|(i, name)| (*name, unit_active(name), attempts[i]))
            .collect();
        for (i, (name, active, att)) in probes.iter().enumerate() {
            if gave_up[i] {
                continue;
            }
            if let Some(line) = give_up_line(name, *active, *att) {
                log(&line);
                gave_up[i] = true;
            }
        }
        let todo = needs_restart(&probes);
        if todo.is_empty() {
            log_unit_outcome(&probes, &gave_up);
            return Boot::Ready;
        }
        // Сигнал мог прийти, пока шли is-active: не рестартуем и не ждём.
        if let Some(why) = boot_interrupt(sig, comp, 0) {
            return why;
        }
        let mut did = false;
        for name in todo {
            let Some(i) = REQUIRED_UNITS.iter().position(|u| *u == name) else { continue };
            did = true;
            attempts[i] = attempts[i].saturating_add(1);
            log(&format!("рестарт {name} (попытка {})", attempts[i]));
            sysctl(&["restart", "--no-block", name]);
        }
        if !did {
            log_unit_outcome(&probes, &gave_up);
            return Boot::Ready;
        }
        if let Some(why) = boot_interrupt(sig, comp, RESTART_WAIT_MS) {
            return why;
        }
    }
}

// ---------------------------------------------------------------- остатки Plasma

fn busctl_bin() -> String {
    env_or("N9_BUSCTL", "busctl")
}

/// `busctl --system ...`: Ok(stdout) или Err(stderr).
fn busctl(args: &[&str]) -> Result<String, String> {
    let o = command(&busctl_bin())
        .args(["--system", "--no-pager"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("busctl не запустился: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).to_string())
    }
}

const MM: &str = "org.freedesktop.ModemManager1";

/// Идёт ли звонок: Calls у каждого модема (Modem.Voice), затем State каждого звонка.
/// Нет ModemManager или нет голосового интерфейса — звонков нет. Любая другая ошибка — Unknown.
fn call_status() -> CallStatus {
    let tree = match busctl(&["--list", "tree", MM]) {
        Ok(t) => t,
        Err(e) if e.contains("not provided") || e.contains("not found") || e.contains("not activatable") => {
            return CallStatus::Idle
        }
        Err(e) => {
            log(&format!("звонки: не удалось получить модемы ({})", e.trim()));
            return CallStatus::Unknown;
        }
    };
    let mut status = CallStatus::Idle;
    for modem in plasma::parse_modem_paths(&tree) {
        let calls = match busctl(&["get-property", MM, &modem, "org.freedesktop.ModemManager1.Modem.Voice", "Calls"]) {
            Ok(o) => plasma::parse_object_paths(&o),
            Err(e) if e.contains("nterface") => continue,
            Err(e) => {
                log(&format!("звонки: Calls {modem}: {}", e.trim()));
                status = CallStatus::Unknown;
                continue;
            }
        };
        for c in calls {
            match busctl(&["get-property", MM, &c, "org.freedesktop.ModemManager1.Call", "State"]) {
                Ok(o) => match plasma::parse_call_state(&o) {
                    Some(st) if plasma::call_state_busy(st) => return CallStatus::Busy,
                    Some(_) => {}
                    None => status = CallStatus::Unknown,
                },
                // Звонок мог исчезнуть между запросами — это не «неизвестно».
                Err(e) if e.contains("nknown object") || e.contains("not exist") => {}
                Err(e) => {
                    log(&format!("звонки: State {c}: {}", e.trim()));
                    status = CallStatus::Unknown;
                }
            }
        }
    }
    status
}

fn dropin_dir(unit: &str) -> Option<PathBuf> {
    let rt = env_or("XDG_RUNTIME_DIR", "");
    (!rt.is_empty()).then(|| Path::new(&rt).join("systemd/user").join(format!("{unit}.d")))
}

/// Удаляет runtime-drop-in'ы «отвязки» от прошлого входа. true — что-то удалено (нужен daemon-reload).
fn remove_detach_dropins() -> bool {
    let mut any = false;
    for (app, _) in plasma::TELEPHONY {
        if let Some(d) = dropin_dir(app) {
            if fs::remove_file(d.join("n9-detach.conf")).is_ok() {
                let _ = fs::remove_dir(&d);
                any = true;
            }
        }
    }
    any
}

/// KDE-демоны телефонии в Plasma-автозапуске имеют PartOf=graphical-session.target, а остановка
/// plasma-workspace.target тянет за собой graphical-session.target. Чтобы погасить Plasma, не оборвав звонок,
/// снимаем PartOf у ЖИВЫХ телефонных автозапусков runtime-drop-in'ом (исчезает при выходе/следующем входе).
fn detach_telephony() -> bool {
    let mut any = false;
    for (app, _) in plasma::TELEPHONY {
        if !unit_active(app) {
            continue;
        }
        let Some(d) = dropin_dir(app) else { continue };
        if fs::create_dir_all(&d).is_ok()
            && fs::write(d.join("n9-detach.conf"), "[Unit]\nPartOf=\n").is_ok()
        {
            log(&format!("{app}: отвязан от graphical-session.target"));
            any = true;
        }
    }
    if any {
        sysctl(&["daemon-reload"]);
    }
    any
}

/// Ждёт процесс не дольше `secs`. Некоторые юниты Plasma тормозят на остановке — сессия не должна висеть.
fn wait_child(child: &mut Child, secs: u64, sig: Option<&Signals>) -> Option<bool> {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if let Ok(Some(_)) = child.try_wait() {
            return Some(false);
        }
        match sig {
            Some(s) => {
                if s.wait(50).into_iter().any(is_term) {
                    return None;
                }
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    Some(true)
}

/// Гасит остатки Plasma списком юнитов через systemd (без pkill). Идемпотентно: нет Plasma — нет действий.
/// Возвращает false, если пришёл сигнал завершения.
fn reap_plasma(sig: Option<&Signals>) -> bool {
    let out = command(&systemctl())
        .args(["--user", "list-units", "--all", "--plain", "--no-legend", "--no-pager"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else { return true };
    let units = plasma::select_plasma_units(&String::from_utf8_lossy(&out.stdout));
    if units.is_empty() {
        return true;
    }
    log(&format!("остатки Plasma ({}): {}", units.len(), units.join(" ")));
    // Телефонию отвязываем ДО остановки Plasma, иначе graphical-session.target унесёт её с собой.
    detach_telephony();
    let mut c = command(&systemctl());
    c.args(["--user", "stop"]).args(&units).stdin(Stdio::null());
    match c.spawn() {
        Ok(mut ch) => match wait_child(&mut ch, 20, sig) {
            None => return false,
            Some(true) => log("остановка Plasma не уложилась в 20 с; продолжаем"),
            Some(false) => {}
        },
        Err(e) => log(&format!("systemctl stop: {e}")),
    }
    true
}

/// Передача KDE-телефонии с автозапуска Plasma на n9-kde-*. true — отложено (звонок идёт), повторить позже.
fn handover_telephony(cfg: &Conf, quiet: bool) -> bool {
    let mut wanted: Vec<&str> = vec![];
    if cfg.dialer.kde() {
        wanted.extend(["n9-kde-modem.service", "n9-kde-telephony.service"]);
    }
    if cfg.sms.kde() {
        wanted.push("n9-kde-spacebar.service");
    }
    let active: Vec<&str> = plasma::TELEPHONY.iter().map(|(a, _)| *a).filter(|a| unit_active(a)).collect();
    // Звонки спрашиваем только если есть что переводить: на обычной загрузке D-Bus не трогаем.
    let call = if plasma::plan_handover(&wanted, &active, CallStatus::Idle) == Handover::Nothing {
        CallStatus::Idle
    } else {
        call_status()
    };
    match plasma::plan_handover(&wanted, &active, call) {
        Handover::Nothing => false,
        Handover::Defer => {
            if !quiet {
                log(&format!("идёт звонок ({call:?}): KDE-телефония остаётся на автозапуске Plasma, повтор позже"));
            }
            true
        }
        Handover::Switch { stop, start } => {
            log(&format!("передача телефонии: stop {} -> start {}", stop.join(" "), start.join(" ")));
            let mut a = vec!["stop"];
            a.extend(stop.iter().map(String::as_str));
            sysctl(&a);
            // Сразу после остановки: окно без демона = остановка + запуск, ничего между.
            let mut b = vec!["start", "--no-block"];
            b.extend(start.iter().map(String::as_str));
            sysctl(&b);
            false
        }
    }
}

fn cmd_run() -> ExitCode {
    let t0 = Instant::now();
    let started = now();
    let sig = Signals::new();
    let _ = fs::create_dir_all(state_dir());
    let _ = fs::write(state_dir().join("inflight"), format!("{started}\n"));
    let fail = |code: u8, why: &str| -> ExitCode {
        log(why);
        let _ = fs::remove_file(state_dir().join("inflight"));
        record_crash(now());
        ExitCode::from(code)
    };

    let rt = env_or("XDG_RUNTIME_DIR", "");
    if rt.is_empty() {
        return fail(2, "нет XDG_RUNTIME_DIR (сессия без logind/pam_systemd)");
    }
    let rt = PathBuf::from(rt);
    if !rt.join("bus").exists() {
        return fail(2, "нет $XDG_RUNTIME_DIR/bus (нет user-менеджера systemd)");
    }
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/bus", rt.display()));
    }

    // Конфиги
    let cfg = parse_conf(&fs::read_to_string(env_or("N9_CONF", "/etc/n9/session.conf")).unwrap_or_default());
    let mut envmap = BTreeMap::new();
    if let Some(p) = std::env::var_os("N9_ENV_FILE") {
        envmap.extend(parse_env(&fs::read_to_string(p).unwrap_or_default()));
    } else {
        envmap.extend(parse_env(&fs::read_to_string("/etc/n9/session.env").unwrap_or_default()));
        if let Some(h) = std::env::var_os("HOME") {
            let p = Path::new(&h).join(".config/n9-session.env");
            envmap.extend(parse_env(&fs::read_to_string(p).unwrap_or_default()));
        }
    }
    envmap.insert("XDG_SESSION_TYPE".into(), "wayland".into());
    envmap.insert("XDG_CURRENT_DESKTOP".into(), "N9".into());
    envmap.insert("XDG_SESSION_DESKTOP".into(), "N9".into());
    for (k, v) in &envmap {
        std::env::set_var(k, v);
    }
    std::env::remove_var("WAYLAND_DISPLAY");
    for k in STALE_ENV {
        std::env::remove_var(k);
    }
    // Подхватить юниты, установленные/обновлённые с прошлого входа (user-менеджер живёт долго: Linger=yes).
    let dropins_removed = remove_detach_dropins(); // runtime-drop-in'ы прошлого входа; перечитает daemon-reload
    if dropins_removed || units_stale() {
        sysctl(&["daemon-reload"]);
    } else {
        log("daemon-reload пропущен: юниты user-менеджера свежие");
    }
    // Чистим устаревшее окружение долгоживущего user-менеджера (Linger=yes), затем импортируем своё.
    let mut unset = vec!["unset-environment"];
    unset.extend(STALE_ENV.iter().copied());
    sysctl(&unset);

    // Остатки Plasma (user@UID пережил restart greetd): kwin держит DRM, plasmashell — Notifications.
    // Телефония тут не трогается; её переводит handover_telephony ниже, когда готов сокет n9-comp.
    if !reap_plasma(Some(&sig)) {
        let _ = fs::remove_file(state_dir().join("inflight"));
        log("получен сигнал завершения при очистке Plasma");
        return ExitCode::SUCCESS;
    }

    let Some(comp) = find_comp(&cfg) else {
        return fail(3, &format!("композитор не найден ({})", cfg.comp));
    };
    log(&format!("старт композитора: {comp} {}", cfg.comp_args.join(" ")));
    let before = snapshot_sockets(&rt);
    let mut child = match command(&comp).args(&cfg.comp_args).stdin(Stdio::null()).spawn() {
        Ok(c) => c,
        Err(e) => return fail(3, &format!("n9-comp не запустился: {e}")),
    };

    // Ждём сокет (или смерть композитора, или SIGTERM).
    let wait_start = Instant::now();
    let display = loop {
        if let Some(n) = find_new_socket(&rt, &before) {
            break n;
        }
        if let Ok(Some(st)) = child.try_wait() {
            return fail(4, &format!("композитор вышел до появления сокета: {st}"));
        }
        if wait_start.elapsed() > SOCKET_TIMEOUT {
            terminate(&mut child, &sig);
            return fail(4, "сокет композитора не появился за 15 с");
        }
        let sigs = sig.wait(25);
        if sigs.iter().copied().any(is_term) {
            terminate(&mut child, &sig);
            let _ = fs::remove_file(state_dir().join("inflight"));
            log("получен сигнал завершения до готовности композитора");
            return ExitCode::SUCCESS;
        }
    };
    log(&format!("сокет готов: {display} ({} мс)", wait_start.elapsed().as_millis()));
    std::env::set_var("WAYLAND_DISPLAY", &display);

    // Окружение в systemd --user и в активацию D-Bus.
    let mut names: Vec<String> =
        ["WAYLAND_DISPLAY", "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "LANG"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    for k in envmap.keys() {
        if !names.contains(k) {
            names.push(k.clone());
        }
    }
    let mut imp = vec!["import-environment".to_string()];
    imp.extend(names.iter().cloned());
    sysctl(&imp.iter().map(String::as_str).collect::<Vec<_>>());
    let mut da = command("dbus-update-activation-environment");
    da.arg("--systemd").args(&names).stdin(Stdio::null());
    if let Err(e) = da.status() {
        log(&format!("dbus-update-activation-environment: {e}"));
    }

    // БЕЗОПАСНОСТЬ: новая сессия композитора всегда начинается с блокировки. Демон n9-lock живёт в долгом
    // user-менеджере (Linger=yes) и мог пережить прошлый композитор (SIGKILL n9-session, рестарт greetd):
    // тогда он не перезапустится сам, и сессия поднялась бы разблокированной. Останавливаем его здесь, а
    // `start n9-session.target` ниже запустит свежий демон с актуальным WAYLAND_DISPLAY и начальной блокировкой.
    // n9-lock — Type=notify (готов, когда композитор подтвердил замок), n9-shell идёт After= него.
    log("сброс n9-lock перед стартом цели (сессия должна начаться заблокированной)");
    sysctl(&["stop", "n9-lock.service"]);

    // Целевая цель и необязательные службы по session.conf.
    // Вызов именно «start --no-block n9-session.target» — на него смотрят тесты отката.
    log("старт n9-session.target");
    sysctl(&["start", "--no-block", "n9-session.target"]);
    // KDE-телефония, оставшаяся от Plasma: переводим на n9-kde-* (если нет звонка), до общего start ниже.
    let mut handover_pending = handover_telephony(&cfg, false);
    let mut optional: Vec<&str> = vec![];
    if cfg.dialer.kde() {
        optional.extend(["n9-kde-telephony.service", "n9-kde-modem.service"]);
    }
    if cfg.sms.kde() {
        optional.push("n9-kde-spacebar.service");
    }
    if cfg.dialer.n9() {
        optional.push("n9-dialer.service");
    }
    if cfg.sms.n9() {
        optional.push("n9-sms.service");
    }
    if !optional.is_empty() {
        let mut a = vec!["start", "--no-block"];
        a.extend(optional.iter().copied());
        sysctl(&a);
    }

    // Обязательные юниты цели. Optional (KDE-телефония, dialer, sms) уже запущены выше
    // и в этот цикл не входят: ни is-active, ни restart.
    let mut stop_req = false;
    let status = match ensure_required(&sig, &mut child) {
        Boot::Term => {
            stop_req = true;
            log("получен сигнал завершения во время проверки служб");
            terminate(&mut child, &sig);
            child.wait().ok()
        }
        Boot::CompGone => child.wait().ok(),
        Boot::Ready => {
            log(&format!("сессия поднята: dialer={:?} sms={:?}", cfg.dialer, cfg.sms));
            if let Ok(Some(st)) = child.try_wait() {
                Some(st)
            } else {
                let retry = Duration::from_millis(env_or("N9_HANDOVER_RETRY_MS", "5000").parse().unwrap_or(5000));
                let mut last_try = Instant::now();
                // Основной цикл: спим в poll без таймаута — в простое ноль пробуждений.
                loop {
                    // Таймаут только пока телефония ждёт конца звонка; иначе спим без пробуждений.
                    let sigs = sig.wait(if handover_pending { retry.as_millis() as i32 } else { -1 });
                    if handover_pending && last_try.elapsed() >= retry {
                        last_try = Instant::now();
                        handover_pending = handover_telephony(&cfg, true);
                        if !handover_pending {
                            log("звонок закончился: телефония переведена на n9-kde-*");
                        }
                    }
                    if sigs.iter().copied().any(is_term) {
                        stop_req = true;
                        terminate(&mut child, &sig);
                        break child.wait().ok();
                    }
                    if let Ok(Some(st)) = child.try_wait() {
                        break Some(st);
                    }
                }
            }
        }
    };
    let alive = t0.elapsed().as_secs();
    log(&format!("композитор завершён: {:?} (жил {alive} с, по запросу: {stop_req})", status));
    stop_all(&optional);
    let _ = fs::remove_file(state_dir().join("inflight"));

    let exit_ok = status.map(|s| s.success() || s.signal() == Some(libc::SIGTERM) && stop_req).unwrap_or(false);
    if stop_req && exit_ok {
        clear_crashes(); // штатный выход пользователя
        return ExitCode::SUCCESS;
    }
    if is_crash(exit_ok, alive) {
        record_crash(now());
        return ExitCode::from(1);
    }
    clear_crashes();
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------- мелкие подкоманды

fn cmd_reap_plasma() -> ExitCode {
    let _ = fs::create_dir_all(state_dir());
    reap_plasma(None);
    ExitCode::SUCCESS
}

fn cmd_handover() -> ExitCode {
    let _ = fs::create_dir_all(state_dir());
    let cfg = parse_conf(&fs::read_to_string(env_or("N9_CONF", "/etc/n9/session.conf")).unwrap_or_default());
    if handover_telephony(&cfg, false) {
        return ExitCode::from(75); // звонок идёт, повторить позже
    }
    ExitCode::SUCCESS
}

fn cmd_cond(args: &[OsString]) -> ExitCode {
    let Some(unit) = args.first() else { return ExitCode::from(255) };
    let r = Command::new(systemctl()).arg("--user").arg("is-active").arg("--quiet").arg(unit).status();
    match r {
        Ok(s) if s.success() => ExitCode::from(1), // другой экземпляр жив -> пропустить без ошибки
        _ => ExitCode::SUCCESS,
    }
}

fn cmd_mark(args: &[OsString]) -> ExitCode {
    let (Some(on), Some(name)) = (args.first(), args.get(1)) else { return ExitCode::from(2) };
    let rt = env_or("XDG_RUNTIME_DIR", "");
    if rt.is_empty() {
        return ExitCode::SUCCESS;
    }
    let dir = Path::new(&rt).join("n9");
    let f = dir.join(format!("{}.active", name.to_string_lossy()));
    if on == "on" {
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(&f, format!("{}\n", std::process::id()));
    } else {
        let _ = fs::remove_file(&f);
    }
    ExitCode::SUCCESS
}

fn cmd_status() -> ExitCode {
    let mode = parse_mode(&fs::read_to_string(mode_file()).unwrap_or_default());
    let t = now();
    println!("режим (файл {}): {:?}", mode_file().display(), mode);
    println!("флаг аварийного отката: {}", if force_flag().exists() { "СТОИТ (следующий вход = Plasma)" } else { "нет" });
    println!("падений за {} с: {}", state::WINDOW_SECS, state::prune(&read_times("crashes"), t).len());
    println!("журнал: {}", state_dir().join("session.log").display());
    ExitCode::SUCCESS
}

fn cmd_reset() -> ExitCode {
    clear_crashes();
    let _ = fs::remove_file(force_flag());
    let _ = fs::remove_file(state_dir().join("inflight"));
    println!("сброшено: падения и флаг force-plasma");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|s| s.to_str()) {
        Some("login") => cmd_login(),
        Some("run") => cmd_run(),
        Some("reap-plasma") => cmd_reap_plasma(),
        Some("handover") => cmd_handover(),
        Some("cond") => cmd_cond(&args[1..]),
        Some("mark") => cmd_mark(&args[1..]),
        Some("status") => cmd_status(),
        Some("reset") => cmd_reset(),
        _ => {
            eprintln!("использование: n9-session login|run|reap-plasma|handover|cond UNIT|mark on|off NAME|status|reset");
            ExitCode::from(2)
        }
    }
}
