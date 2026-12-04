//! Интеграционные тесты: настоящий n9-session + заглушки композитора/systemctl/Plasma.
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_n9-session"))
}
fn example(n: &str) -> PathBuf {
    bin().parent().unwrap().join("examples").join(n)
}
struct Env {
    dir: PathBuf,
    _bus: UnixListener,
}
fn setup(name: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("n9s-test-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("rt")).unwrap();
    std::fs::create_dir_all(dir.join("state")).unwrap();
    let bus = UnixListener::bind(dir.join("rt/bus")).unwrap();
    Env { dir, _bus: bus }
}
fn cmd(e: &Env, sub: &str) -> Command {
    let mut c = Command::new(bin());
    c.arg(sub)
        .env("XDG_RUNTIME_DIR", e.dir.join("rt"))
        .env("N9_STATE_DIR", e.dir.join("state"))
        .env("N9_MODE_FILE", e.dir.join("mode"))
        .env("N9_CONF", e.dir.join("session.conf"))
        .env("N9_ENV_FILE", e.dir.join("session.env"))
        .env("N9_COMP", "x")
        .env("N9_SYSTEMCTL", example("fake_systemctl"))
        .env("N9_BUSCTL", example("fake_busctl"))
        .env("FAKE_BUSCTL_LOG", e.dir.join("busctl.log"))
        .env("FAKE_SYSTEMCTL_LOG", e.dir.join("sysctl.log"))
        .env("N9_PLASMA_SESSION", example("fake_plasma"))
        .env("FAKE_PLASMA_MARK", e.dir.join("plasma.mark"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null());
    c
}
fn conf(e: &Env, comp: &Path, extra: &str) {
    std::fs::write(e.dir.join("session.conf"), format!("comp = {}\n{}", comp.display(), extra)).unwrap();
}
fn sysctl_log(e: &Env) -> String {
    std::fs::read_to_string(e.dir.join("sysctl.log")).unwrap_or_default()
}

#[test]
fn run_happy_path_and_term() {
    let e = setup("happy");
    conf(&e, &example("fake_comp"), "dialer = both\nsms = n9\n");
    let mut ch = cmd(&e, "run").spawn().unwrap();
    // ждём «target запущен»
    let t = Instant::now();
    while !sysctl_log(&e).contains("start --no-block n9-session.target") {
        assert!(t.elapsed() < Duration::from_secs(10), "не дождались старта target:\n{}", sysctl_log(&e));
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = sysctl_log(&e);
    assert!(log.contains("import-environment WAYLAND_DISPLAY"), "{log}");
    assert!(log.contains("unset-environment KDE_FULL_SESSION"), "{log}");
    assert!(log.contains("n9-kde-telephony.service n9-kde-modem.service n9-dialer.service n9-sms.service"), "{log}");
    assert!(!log.contains("n9-kde-spacebar"), "{log}");
    assert!(e.dir.join("state/inflight").exists());
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    let st = ch.wait().unwrap();
    assert!(st.success(), "{st}");
    let stopped = sysctl_log(&e);
    assert!(stopped.contains("stop n9-session.target"), "{stopped}");
    assert!(stopped.contains("stop n9-dialer.service"), "{stopped}");
    assert!(stopped.contains("stop n9-sms.service"), "{stopped}");
    assert!(!stopped.contains("stop n9-kde-"), "{stopped}");
    assert!(!e.dir.join("state/inflight").exists());
    assert!(!e.dir.join("state/crashes").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

/// Безопасность: перед стартом цели старый демон замка гасится, свежий (initial lock) поднимает цель.
#[test]
fn session_start_resets_lock_daemon_before_target() {
    let e = setup("lockreset");
    conf(&e, &example("fake_comp"), "");
    let mut ch = cmd(&e, "run").spawn().unwrap();
    let t = Instant::now();
    while !sysctl_log(&e).contains("start --no-block n9-session.target") {
        assert!(t.elapsed() < Duration::from_secs(10), "не дождались старта target:\n{}", sysctl_log(&e));
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = sysctl_log(&e);
    let stop = log.find("stop n9-lock.service").unwrap_or_else(|| panic!("нет stop n9-lock:\n{log}"));
    let start = log.find("start --no-block n9-session.target").unwrap();
    let env = log.find("import-environment WAYLAND_DISPLAY").unwrap();
    assert!(env < stop && stop < start, "порядок: окружение -> stop n9-lock -> start target:\n{log}");
    assert_eq!(count_sub(&log, "stop n9-lock.service"), 1, "{log}");
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn comp_dies_records_crash() {
    let e = setup("die");
    conf(&e, &example("fake_comp"), "");
    let st = cmd(&e, "run").env("FAKE_COMP_MODE", "die").status().unwrap();
    assert_eq!(st.code(), Some(4));
    let c = std::fs::read_to_string(e.dir.join("state/crashes")).unwrap();
    assert_eq!(c.lines().count(), 1);
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn three_crashes_fall_back_to_plasma() {
    let e = setup("fallback");
    conf(&e, &example("fake_comp"), "");
    std::fs::write(e.dir.join("mode"), "n9\n").unwrap();
    for i in 0..3 {
        let st = cmd(&e, "login").env("FAKE_COMP_MODE", "die").status().unwrap();
        assert_eq!(st.code(), Some(4), "попытка {i}");
        assert!(!e.dir.join("plasma.mark").exists());
    }
    // четвёртый вход — уже Plasma
    let st = cmd(&e, "login").env("FAKE_COMP_MODE", "die").status().unwrap();
    assert!(st.success());
    assert!(e.dir.join("plasma.mark").exists(), "Plasma не запущена");
    assert!(e.dir.join("state/force-plasma").exists());
    // флаг держится, пока не сбросят
    std::fs::remove_file(e.dir.join("plasma.mark")).unwrap();
    cmd(&e, "login").status().unwrap();
    assert!(e.dir.join("plasma.mark").exists());
    // reset -> снова n9
    assert!(cmd(&e, "reset").status().unwrap().success());
    std::fs::remove_file(e.dir.join("plasma.mark")).unwrap();
    let mut ch = cmd(&e, "login").spawn().unwrap();
    let t = Instant::now();
    while !sysctl_log(&e).contains("start --no-block n9-session.target") {
        assert!(t.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!e.dir.join("plasma.mark").exists());
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn default_mode_is_plasma_when_no_file() {
    let e = setup("plasma");
    let st = cmd(&e, "login").status().unwrap();
    assert!(st.success());
    assert!(e.dir.join("plasma.mark").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn stale_inflight_counts_as_crash() {
    let e = setup("inflight");
    std::fs::write(e.dir.join("mode"), "n9\n").unwrap();
    conf(&e, &example("fake_comp"), "");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    std::fs::write(e.dir.join("state/crashes"), format!("{}\n{}\n", now - 30, now - 20)).unwrap();
    std::fs::write(e.dir.join("state/inflight"), format!("{}\n", now - 10)).unwrap();
    let st = cmd(&e, "login").status().unwrap();
    assert!(st.success());
    assert!(e.dir.join("plasma.mark").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn cond_skips_when_active() {
    let e = setup("cond");
    // заглушка systemctl всегда выходит 0 => is-active "активен" => пропуск (код 1)
    let st = cmd(&e, "cond").arg("some.service").status().unwrap();
    assert_eq!(st.code(), Some(1));
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn plasma_login_removes_stale_markers() {
    let e = setup("marker");
    let dir = e.dir.join("rt/n9");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("kde-telephony.active"), "1\n").unwrap();
    // systemctl is-active -> 3 (неактивна) => маркер устарел
    let st = cmd(&e, "login").env("FAKE_SYSTEMCTL_RC", "3").status().unwrap();
    assert!(st.success());
    assert!(!dir.join("kde-telephony.active").exists());
    // активна => маркер остаётся
    std::fs::write(dir.join("kde-telephony.active"), "1\n").unwrap();
    cmd(&e, "login").status().unwrap();
    assert!(dir.join("kde-telephony.active").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

const REQUIRED: &[&str] = &[
    "n9-notifyd.service",
    "n9-powerd.service",
    "n9-lock.service",
    "n9-shell.service",
    "n9-keyboard.service",
    "n9-polkit.service",
    "n9-clock.service",
];

fn session_log(e: &Env) -> String {
    std::fs::read_to_string(e.dir.join("state/session.log")).unwrap_or_default()
}

fn count_sub(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

fn wait_until(e: &Env, mut pred: impl FnMut(&str, &str) -> bool, what: &str) {
    let t = Instant::now();
    loop {
        let sys = sysctl_log(e);
        let ses = session_log(e);
        if pred(&sys, &ses) {
            return;
        }
        assert!(t.elapsed() < Duration::from_secs(8), "{what}\nsys:\n{sys}\nses:\n{ses}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn assert_phone_not_touched(log: &str) {
    for b in [
        "ModemManager",
        "n9-callaudiod",
        "pipewire",
        "wireplumber",
        "n9-dialer",
        "n9-sms",
        "n9-kde-telephony",
        "n9-kde-modem",
        "disable",
        "mask",
    ] {
        assert!(!log.contains(b), "{b} в журнале systemctl:\n{log}");
    }
    // Автозапуски KDE-телефонии можно только опрашивать (is-active/show), но не менять им состояние.
    for l in log.lines().filter(|l| l.contains("org.kde.telephony") || l.contains("spacebar")) {
        assert!(!["stop", "restart", "kill", "disable", "mask", "start"].iter().any(|v| l.contains(&format!(" {v} "))), "{l}");
    }
}

#[test]
fn required_units_one_pass_when_active() {
    let e = setup("req-up");
    conf(&e, &example("fake_comp"), "dialer = none\nsms = none\n");
    let mut ch = cmd(&e, "run").spawn().unwrap();
    wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались сессии");
    let sys = sysctl_log(&e);
    let ses = session_log(&e);
    assert!(sys.contains("start --no-block n9-session.target"), "{sys}");
    assert!(ses.contains("старт n9-session.target"), "{ses}");
    assert!(!sys.contains("restart"), "{sys}");
    assert!(!ses.contains("рестарт"), "{ses}");
    assert!(!ses.contains("не поднялась"), "{ses}");
    for u in REQUIRED {
        assert!(ses.contains(&format!("служба {u}: активна")), "{ses}");
        assert_eq!(count_sub(&sys, &format!("is-active --quiet {u}")), 1, "{sys}");
    }
    assert_phone_not_touched(&sys);
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    let st = ch.wait().unwrap();
    assert!(st.success(), "{st}");
    assert!(sysctl_log(&e).contains("stop n9-session.target"));
    assert!(!e.dir.join("state/inflight").exists());
    assert!(!e.dir.join("state/crashes").exists());
    assert!(!e.dir.join("state/force-plasma").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn activating_unit_is_not_restarted() {
    let e = setup("req-activating");
    conf(&e, &example("fake_comp"), "dialer = none\nsms = none\n");
    let mut ch = cmd(&e, "run").env("FAKE_SYSTEMCTL_ACTIVATING", "n9-notifyd.service").spawn().unwrap();
    wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались сессии");
    let sys = sysctl_log(&e);
    assert!(!sys.contains("restart"), "{sys}");
    assert!(sys.contains("show -p ActiveState -p Job n9-notifyd.service"), "{sys}");
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    assert!(ch.wait().unwrap().success());
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn down_unit_two_restarts_then_give_up() {
    let e = setup("req-down");
    conf(&e, &example("fake_comp"), "dialer = none\nsms = none\n");
    let mut ch = cmd(&e, "run").env("FAKE_SYSTEMCTL_DOWN", "n9-lock.service").spawn().unwrap();
    wait_until(
        &e,
        |_, ses| ses.contains("служба n9-lock.service: не поднялась после 2 попыток"),
        "не дождались отказа от рестарта",
    );
    let sys = sysctl_log(&e);
    let ses = session_log(&e);
    assert_eq!(count_sub(&sys, "restart --no-block n9-lock.service"), 2, "{sys}");
    assert!(ses.contains("рестарт n9-lock.service (попытка 1)"), "{ses}");
    assert!(ses.contains("рестарт n9-lock.service (попытка 2)"), "{ses}");
    assert!(!ses.contains("рестарт n9-lock.service (попытка 3)"), "{ses}");
    assert_eq!(count_sub(&ses, "бюджет рестартов исчерпан"), 1, "{ses}");
    for u in REQUIRED {
        if *u == "n9-lock.service" {
            assert_eq!(count_sub(&sys, &format!("is-active --quiet {u}")), 3, "{sys}");
        } else {
            assert!(ses.contains(&format!("служба {u}: активна")), "{ses}");
            assert_eq!(count_sub(&sys, &format!("restart --no-block {u}")), 0, "{sys}");
        }
    }
    assert_phone_not_touched(&sys);
    assert!(ses.contains("сессия поднята"), "{ses}");
    assert!(e.dir.join("state/inflight").exists());
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    let st = ch.wait().unwrap();
    assert!(st.success(), "{st}");
    assert!(sysctl_log(&e).contains("stop n9-session.target"));
    assert!(!sysctl_log(&e).contains("stop ModemManager"));
    assert!(!sysctl_log(&e).contains("stop n9-callaudiod"));
    assert!(!sysctl_log(&e).contains("stop pipewire"));
    assert!(!sysctl_log(&e).contains("stop wireplumber"));
    assert!(!e.dir.join("state/crashes").exists());
    assert!(!e.dir.join("state/force-plasma").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn down_unit_recovers_within_two_restarts() {
    let e = setup("req-recover");
    conf(&e, &example("fake_comp"), "dialer = none\nsms = none\n");
    let budget = e.dir.join("down-budget");
    std::fs::write(&budget, "n9-clock.service 2\n").unwrap();
    let mut ch = cmd(&e, "run").env("FAKE_SYSTEMCTL_DOWN_BUDGET", &budget).spawn().unwrap();
    wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались подъёма");
    let sys = sysctl_log(&e);
    let ses = session_log(&e);
    assert_eq!(count_sub(&sys, "restart --no-block n9-clock.service"), 2, "{sys}");
    assert!(ses.contains("служба n9-clock.service: активна"), "{ses}");
    assert!(!ses.contains("не поднялась"), "{ses}");
    assert_eq!(count_sub(&sys, "is-active --quiet n9-clock.service"), 3, "{sys}");
    for u in REQUIRED {
        if *u != "n9-clock.service" {
            assert_eq!(count_sub(&sys, &format!("restart --no-block {u}")), 0, "{sys}");
        }
    }
    assert_phone_not_touched(&sys);
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    assert!(ch.wait().unwrap().success());
    assert!(!e.dir.join("state/crashes").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn sigterm_during_unit_check_is_clean_exit() {
    let e = setup("req-term");
    conf(&e, &example("fake_comp"), "dialer = none\nsms = none\n");
    let hold = e.dir.join("hold");
    let mut ch = cmd(&e, "run")
        .env("FAKE_SYSTEMCTL_DOWN", "n9-shell.service")
        .env("FAKE_SYSTEMCTL_HOLD_RESTART", &hold)
        .spawn()
        .unwrap();
    wait_until(&e, |sys, _| sys.contains("restart --no-block n9-shell.service"), "нет рестарта");
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    std::fs::write(&hold, "go\n").unwrap();
    let st = ch.wait().unwrap();
    assert!(st.success(), "{st}");
    let sys = sysctl_log(&e);
    let ses = session_log(&e);
    assert!(ses.contains("получен сигнал завершения во время проверки служб"), "{ses}");
    assert!(!ses.contains("сессия поднята"), "{ses}");
    assert!(!ses.contains("не поднялась"), "{ses}");
    assert_eq!(count_sub(&sys, "restart --no-block n9-shell.service"), 1, "{sys}");
    assert!(sys.contains("stop n9-session.target"), "{sys}");
    assert!(!sys.contains("stop ModemManager"), "{sys}");
    assert!(!sys.contains("stop n9-callaudiod"), "{sys}");
    assert!(!sys.contains("stop pipewire"), "{sys}");
    assert!(!sys.contains("stop wireplumber"), "{sys}");
    assert_phone_not_touched(&sys);
    assert!(!e.dir.join("state/inflight").exists());
    assert!(!e.dir.join("state/crashes").exists());
    assert!(!e.dir.join("state/force-plasma").exists());
    std::fs::remove_dir_all(&e.dir).ok();
}

// ---------------------------------------------------------------- остатки Plasma

const PLASMA_LIST: &str = "\
plasma-workspace-wayland.target loaded active active Plasma
plasma-kwin_wayland.service loaded active running kwin
plasma-plasmashell.service loaded active running shell
app-org.kde.modem.daemon@autostart.service loaded active running Modem
app-org.kde.telephony.daemon@autostart.service loaded active running Tel
app-org.kde.spacebar.daemon@autostart.service loaded active running SMS
n9-notifyd.service loaded active running notifyd
pipewire.service loaded active running pw
";

fn with_plasma(e: &Env) {
    std::fs::write(e.dir.join("list"), PLASMA_LIST).unwrap();
}

/// Первая позиция подстроки в журнале systemctl (для проверки порядка).
fn pos(log: &str, needle: &str) -> usize {
    log.find(needle).unwrap_or_else(|| panic!("нет «{needle}» в:\n{log}"))
}

#[test]
fn run_reaps_plasma_then_hands_over_telephony_when_idle() {
    let e = setup("reap-idle");
    with_plasma(&e);
    conf(&e, &example("fake_comp"), "dialer = kde\nsms = kde\n");
    let mut ch = cmd(&e, "run").env("FAKE_SYSTEMCTL_LIST", e.dir.join("list")).env("FAKE_SYSTEMCTL_APP_UP", "1").env("FAKE_BUSCTL_MODE", "idle").spawn().unwrap();
    wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались сессии");
    let log = sysctl_log(&e);
    // Plasma гасится списком, цель первой, до старта n9-session.target
    let stop = pos(&log, "stop plasma-workspace-wayland.target plasma-kwin_wayland.service plasma-plasmashell.service");
    assert!(stop < pos(&log, "start --no-block n9-session.target"), "{log}");
    // Телефония отвязана от graphical-session ДО остановки Plasma
    let dropin = e.dir.join("rt/systemd/user/app-org.kde.modem.daemon@autostart.service.d/n9-detach.conf");
    assert!(dropin.exists(), "{log}");
    assert!(std::fs::read_to_string(dropin).unwrap().contains("PartOf=\n"));
    // Передача: stop трёх автозапусков, затем сразу start n9-kde-* (modem первым)
    let hs = pos(&log, "stop app-org.kde.modem.daemon@autostart.service app-org.kde.telephony.daemon@autostart.service app-org.kde.spacebar.daemon@autostart.service");
    let hstart = pos(&log, "start --no-block n9-kde-modem.service n9-kde-telephony.service n9-kde-spacebar.service");
    assert!(stop < hs && hs < hstart, "{log}");
    // Ни n9-, ни звук, ни телефонные сервисы Plasma-pkill'ом не гасятся
    assert!(!log.contains("stop n9-notifyd") && !log.contains("stop pipewire"), "{log}");
    assert!(!log.contains("pkill") && !log.contains("kill"), "{log}");
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn active_call_keeps_kde_telephony_and_retries_later() {
    let e = setup("reap-call");
    with_plasma(&e);
    conf(&e, &example("fake_comp"), "dialer = kde\nsms = kde\n");
    let mut ch = cmd(&e, "run").env("FAKE_SYSTEMCTL_LIST", e.dir.join("list")).env("FAKE_SYSTEMCTL_APP_UP", "1").env("FAKE_BUSCTL_MODE", "call").spawn().unwrap();
    wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались сессии");
    let log = sysctl_log(&e);
    let ses = session_log(&e);
    assert!(ses.contains("идёт звонок"), "{ses}");
    // Plasma погашена, но автозапуски телефонии не остановлены и n9-kde-* не стартуем вне общего start
    assert!(log.contains("stop plasma-workspace-wayland.target"), "{log}");
    assert!(!log.contains("stop app-org.kde"), "{log}");
    // ...и отвязаны, чтобы stop graphical-session.target их не унёс
    assert!(e.dir.join("rt/systemd/user/app-org.kde.telephony.daemon@autostart.service.d/n9-detach.conf").exists());
    // busctl опрашивал Calls у модема и State у звонка
    let bl = std::fs::read_to_string(e.dir.join("busctl.log")).unwrap();
    assert!(bl.contains("org.freedesktop.ModemManager1.Modem.Voice Calls"), "{bl}");
    assert!(bl.contains("org.freedesktop.ModemManager1.Call State"), "{bl}");
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn unknown_call_state_is_treated_as_busy() {
    let e = setup("reap-err");
    with_plasma(&e);
    conf(&e, &example("fake_comp"), "dialer = kde\nsms = none\n");
    let mut ch = cmd(&e, "run").env("FAKE_SYSTEMCTL_LIST", e.dir.join("list")).env("FAKE_SYSTEMCTL_APP_UP", "1").env("FAKE_BUSCTL_MODE", "err").spawn().unwrap();
    wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались сессии");
    assert!(!sysctl_log(&e).contains("stop app-org.kde"), "{}", sysctl_log(&e));
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    std::fs::remove_dir_all(&e.dir).ok();
}

#[test]
fn ended_call_or_no_modemmanager_does_not_block_handover() {
    for mode in ["ended", "none"] {
        let e = setup(&format!("reap-{mode}"));
        with_plasma(&e);
        conf(&e, &example("fake_comp"), "dialer = kde\nsms = none\n");
        let mut ch = cmd(&e, "run").env("FAKE_SYSTEMCTL_LIST", e.dir.join("list")).env("FAKE_SYSTEMCTL_APP_UP", "1").env("FAKE_BUSCTL_MODE", mode).spawn().unwrap();
        wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались сессии");
        let log = sysctl_log(&e);
        assert!(log.contains("stop app-org.kde.modem.daemon@autostart.service app-org.kde.telephony.daemon@autostart.service\n"), "{mode}: {log}");
        assert!(!log.contains("stop app-org.kde.spacebar") && !log.contains("n9-kde-spacebar"), "{mode}: sms не KDE: {log}");
        unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
        ch.wait().unwrap();
        std::fs::remove_dir_all(&e.dir).ok();
    }
}

/// Обычная загрузка: Plasma не запускалась (list-units пуст, автозапусков нет) — ни одного stop, ни одного busctl.
#[test]
fn clean_boot_touches_nothing() {
    let e = setup("reap-clean");
    conf(&e, &example("fake_comp"), "dialer = kde\nsms = kde\n");
    // Plasma не запускалась: list-units пуст, app-org.kde.* неактивны (дефолт заглушки)
    let mut ch = cmd(&e, "run").spawn().unwrap();
    wait_until(&e, |_, ses| ses.contains("сессия поднята"), "не дождались сессии");
    let log = sysctl_log(&e);
    assert!(!log.contains("plasma-"), "{log}");
    assert!(!log.contains("stop app-org.kde"), "{log}");
    assert!(!e.dir.join("busctl.log").exists(), "busctl вызван без нужды");
    assert!(!e.dir.join("rt/systemd").exists());
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    std::fs::remove_dir_all(&e.dir).ok();
}


/// Ручной `n9-session handover` во время звонка: код 75, ничего не останавливает; без звонка — переводит.
#[test]
fn handover_cli_defers_with_75() {
    let e = setup("handover-cli");
    conf(&e, &example("fake_comp"), "dialer = kde\nsms = kde\n");
    let st = cmd(&e, "handover").env("FAKE_SYSTEMCTL_APP_UP", "1").env("FAKE_BUSCTL_MODE", "call").status().unwrap();
    assert_eq!(st.code(), Some(75));
    assert!(!sysctl_log(&e).contains("stop app-org.kde"));
    let st = cmd(&e, "handover").env("FAKE_SYSTEMCTL_APP_UP", "1").env("FAKE_BUSCTL_MODE", "idle").status().unwrap();
    assert!(st.success());
    assert!(sysctl_log(&e).contains("stop app-org.kde.modem.daemon@autostart.service"));
    std::fs::remove_dir_all(&e.dir).ok();
}

/// Вход в Plasma не должен оставлять наши drop-in'ы отвязки.
#[test]
fn plasma_login_removes_detach_dropins() {
    let e = setup("detach-clean");
    let d = e.dir.join("rt/systemd/user/app-org.kde.modem.daemon@autostart.service.d");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("n9-detach.conf"), "[Unit]\nPartOf=\n").unwrap();
    let st = cmd(&e, "login").status().unwrap();
    let _ = st;
    assert!(!d.join("n9-detach.conf").exists());
    assert!(sysctl_log(&e).contains("daemon-reload"));
    std::fs::remove_dir_all(&e.dir).ok();
}

/// Звонок идёт при входе, потом заканчивается: телефония переводится сама, без перезапуска сессии.
#[test]
fn deferred_handover_completes_after_call_ends() {
    let e = setup("reap-retry");
    with_plasma(&e);
    conf(&e, &example("fake_comp"), "dialer = kde\nsms = none\n");
    let mode = e.dir.join("busmode");
    std::fs::write(&mode, "call").unwrap();
    let mut ch = cmd(&e, "run")
        .env("FAKE_SYSTEMCTL_LIST", e.dir.join("list"))
        .env("FAKE_SYSTEMCTL_APP_UP", "1")
        .env("FAKE_BUSCTL_MODE_FILE", &mode)
        .env("N9_HANDOVER_RETRY_MS", "100")
        .spawn()
        .unwrap();
    wait_until(&e, |_, ses| ses.contains("идёт звонок"), "не отложили передачу");
    assert!(!sysctl_log(&e).contains("stop app-org.kde"), "{}", sysctl_log(&e));
    std::fs::write(&mode, "idle").unwrap();
    wait_until(&e, |log, _| log.contains("stop app-org.kde.modem.daemon@autostart.service"), "не перевели после звонка");
    wait_until(&e, |_, ses| ses.contains("звонок закончился"), "нет записи о переводе");
    let log = sysctl_log(&e);
    assert!(pos(&log, "stop app-org.kde.modem") < pos(&log, "start --no-block n9-kde-modem.service n9-kde-telephony.service\n"), "{log}");
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    std::fs::remove_dir_all(&e.dir).ok();
}

fn run_until_target(e: &Env, fresh: bool, stale: &str) -> String {
    let mut c = cmd(e, "run");
    if fresh {
        c.env("FAKE_SYSTEMCTL_FRESH", "1");
    }
    if !stale.is_empty() {
        c.env("FAKE_SYSTEMCTL_STALE", stale);
    }
    let mut ch = c.spawn().unwrap();
    let t = Instant::now();
    while !sysctl_log(e).contains("start --no-block n9-session.target") {
        assert!(t.elapsed() < Duration::from_secs(10), "не дождались старта target:\n{}", sysctl_log(e));
        std::thread::sleep(Duration::from_millis(50));
    }
    unsafe { libc::kill(ch.id() as i32, libc::SIGTERM) };
    ch.wait().unwrap();
    sysctl_log(e)
}

/// Свежий user-менеджер (юниты не менялись на диске): лишний daemon-reload не делаем, он блокирует D-Bus на секунды.
#[test]
fn run_skips_daemon_reload_when_units_fresh() {
    let e = setup("reload-fresh");
    conf(&e, &example("fake_comp"), "");
    let log = run_until_target(&e, true, "");
    assert!(!log.contains("daemon-reload"), "{log}");
    assert!(log.contains("NeedDaemonReload"), "{log}");
    std::fs::remove_dir_all(&e.dir).ok();
}

/// Юнит изменился на диске после загрузки менеджера (Linger): reload обязателен и идёт до запуска цели.
#[test]
fn run_reloads_when_a_unit_is_stale() {
    let e = setup("reload-stale");
    conf(&e, &example("fake_comp"), "");
    let log = run_until_target(&e, true, "n9-shell.service");
    let r = log.find("daemon-reload").unwrap_or_else(|| panic!("нет daemon-reload:\n{log}"));
    assert!(r < log.find("start --no-block n9-session.target").unwrap(), "{log}");
    std::fs::remove_dir_all(&e.dir).ok();
}

/// Неясный ответ systemctl (по умолчанию заглушка молчит) -> безопасный reload.
#[test]
fn run_reloads_when_unit_state_unknown() {
    let e = setup("reload-unknown");
    conf(&e, &example("fake_comp"), "");
    let log = run_until_target(&e, false, "");
    assert!(log.contains("daemon-reload"), "{log}");
    std::fs::remove_dir_all(&e.dir).ok();
}
