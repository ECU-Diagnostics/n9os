//! Контроллер: единственный владелец машины состояний; применяет её решения.
use crate::backlight::{Backlight, RAMP_TICK_MS};
use crate::config::Config;
use crate::dbus::{Shared, IFACE, PATH};
use crate::logic::{In, Logic, LogicCfg, Out};
use crate::msg::{Cmd, Msg, WlCmd};
use crate::policy::{self, AmbientIn, LightEffect, LightState};
use crate::wl::WlHandle;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::Value;

/// Сессионная шина: destination и интерфейс org.n9.Shell1, путь /org/n9/Shell.
const SHELL_NAME: &str = "org.n9.Shell1";
const SHELL_PATH: &str = "/org/n9/Shell";

pub struct Ctl {
    pub cfg: Config,
    pub rx: Receiver<Msg>,
    pub session: Connection,
    pub system: Connection,
    pub wl: WlHandle,
    pub backlight: Option<Backlight>,
    pub shared: Arc<Shared>,
    pub wl_power_mgr: bool,
    pub wl_ready: bool,
    pub vol_tx: Sender<i32>,
    pub light: LightState,
    pub gen: Arc<AtomicU64>,
    /// Поток опроса датчика/конфига: будится при включении экрана.
    pub policy_thread: Option<std::thread::Thread>,
}

fn emit(conn: &Connection, name: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
    if let Err(e) = conn.emit_signal(None::<&str>, PATH, IFACE, name, body) {
        eprintln!("n9-powerd: сигнал {name}: {e}");
    }
}

fn props_changed(conn: &Connection, props: &[(&str, Value<'_>)]) {
    let map: HashMap<&str, Value<'_>> = props.iter().map(|(k, v)| (*k, v.clone())).collect();
    let inv: Vec<&str> = Vec::new();
    if let Err(e) = conn.emit_signal(
        None::<&str>,
        PATH,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        &(IFACE, map, inv),
    ) {
        eprintln!("n9-powerd: PropertiesChanged: {e}");
    }
}

/// Доля для ShowOsd: конечное число в 0..=1. NaN → 0.
/// Mute сюда не передаётся и уровень не обнуляет — флаг muted уходит отдельно в VolumeChanged.
fn osd_fraction(level: f64) -> f64 {
    if level.is_nan() {
        0.0
    } else if level < 0.0 {
        0.0
    } else if level > 1.0 {
        1.0
    } else {
        level
    }
}

/// Вызов метода оболочки. Нет имени или метода — только stderr, без паники.
fn call_shell(conn: &Connection, method: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
    if let Err(e) = conn.call_method(Some(SHELL_NAME), SHELL_PATH, Some(SHELL_NAME), method, body) {
        eprintln!("n9-powerd: {SHELL_NAME}.{method}: {e}");
    }
}

/// ShowOsd(s kind, d value). value прижимается к 0..=1.
fn show_osd(conn: &Connection, kind: &str, value: f64) {
    call_shell(conn, "ShowOsd", &(kind, osd_fraction(value)));
}

enum ShellJob {
    /// ShowPowerMenu() без аргументов.
    PowerMenu,
    /// ShowOsd(kind, value), value ещё сырой.
    Osd(&'static str, f64),
}

/// Один поток на все вызовы оболочки. run() и поток громкости только кладут запрос в канал
/// и не держат мьютекс на время метода (метода ShowPowerMenu в n9-shell ещё может не быть).
fn shell_tx(conn: &Connection) -> &'static Sender<ShellJob> {
    static SLOT: OnceLock<Sender<ShellJob>> = OnceLock::new();
    SLOT.get_or_init(|| {
        let (tx, rx) = channel::<ShellJob>();
        let conn = conn.clone();
        if let Err(e) = std::thread::Builder::new().name("shell".into()).spawn(move || {
            while let Ok(job) = rx.recv() {
                match job {
                    ShellJob::PowerMenu => call_shell(&conn, "ShowPowerMenu", &()),
                    ShellJob::Osd(kind, value) => show_osd(&conn, kind, value),
                }
            }
        }) {
            eprintln!("n9-powerd: поток shell: {e}");
        }
        tx
    })
}

fn post_shell(conn: &Connection, job: ShellJob) {
    if shell_tx(conn).send(job).is_err() {
        eprintln!("n9-powerd: оболочка: поток вызовов недоступен");
    }
}

/// Оценка уровня, если wpctl молчит.
/// База — `last`, когда это конечное число, иначе 0.5. NaN и бесконечность не база.
/// Шаг — процентные пункты (`delta_percent / 100`), итог в 0.0..=1.0.
pub fn optimistic_level(last: Option<f64>, delta_percent: i32) -> f64 {
    let base = match last {
        Some(v) if v.is_finite() => v,
        _ => 0.5,
    };
    (base + f64::from(delta_percent) / 100.0).clamp(0.0, 1.0)
}

/// Нет sysfs: доля не опускается в ноль (0 на телефоне — след умершего процесса при погашенном экране).
const BRIGHTNESS_FLOOR: f64 = 0.02;

fn brightness_estimate(current: f64, delta_percent: i32) -> f64 {
    optimistic_level(Some(current), delta_percent).max(BRIGHTNESS_FLOOR)
}

/// Рабочий поток громкости: wpctl set-volume + get-volume, затем VolumeChanged и ShowOsd.
/// Канал не блокирует run(). Если set или разбор не удались — оценка и всё равно сигнал и OSD.
pub fn spawn_volume_worker(session: Connection, step_hint: u32) -> Sender<i32> {
    let (tx, rx) = channel::<i32>();
    std::thread::Builder::new()
        .name("volume".into())
        .spawn(move || {
            let _ = step_hint;
            let mut last: Option<f64> = None;
            while let Ok(mut d) = rx.recv() {
                while let Ok(more) = rx.try_recv() {
                    d += more;
                }
                if d == 0 {
                    continue;
                }
                let arg = format!("{}%{}", d.abs(), if d > 0 { "+" } else { "-" });
                let set_ok = match std::process::Command::new("wpctl")
                    .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &arg])
                    .status()
                {
                    Ok(st) => st.success(),
                    Err(_) => false,
                };
                // Разбор только после успешного set: иначе get-volume — старый уровень, без шага.
                let parsed = if set_ok {
                    std::process::Command::new("wpctl")
                        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
                        .output()
                        .ok()
                        .and_then(|o| parse_volume(&String::from_utf8_lossy(&o.stdout)))
                } else {
                    None
                };
                let (level, muted) = if let Some(pair) = parsed {
                    pair
                } else {
                    let level = optimistic_level(last, d);
                    eprintln!("n9-powerd: wpctl: шаг {d}% не подтверждён, оценка {level}");
                    (level, false)
                };
                last = Some(level);
                emit(&session, "VolumeChanged", &(level, muted));
                // Реальный level даже при muted: оболочка читает muted из VolumeChanged.
                post_shell(&session, ShellJob::Osd("volume", level));
            }
        })
        .ok();
    tx
}

pub fn parse_volume(s: &str) -> Option<(f64, bool)> {
    let rest = s.trim().strip_prefix("Volume:")?;
    let level: f64 = rest.split_whitespace().next()?.parse().ok()?;
    Some((level, rest.contains("[MUTED]")))
}

impl Ctl {
    fn logind(&self) -> zbus::Result<Proxy<'static>> {
        Proxy::new(&self.system, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager")
    }

    fn idle_inhibited(&self) -> bool {
        let Ok(p) = self.logind() else { return false };
        let r: zbus::Result<Vec<(String, String, String, String, u32, u32)>> = p.call("ListInhibitors", &());
        match r {
            Ok(v) => v.iter().any(|(what, who, _, mode, _, _)| what.split(':').any(|w| w == "idle") && mode == "block" && !who.contains("n9-powerd")),
            Err(_) => false,
        }
    }

    fn lock_session(&self) {
        let r = Proxy::new(&self.system, "org.freedesktop.login1", "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session")
            .and_then(|p| p.call::<_, _, ()>("Lock", &()));
        if let Err(e) = r {
            eprintln!("n9-powerd: Lock: {e}");
        }
    }

    fn use_wlr(&self) -> bool {
        match self.cfg.screen_backend.as_str() {
            "wlr" => true,
            "kscreen" => false,
            _ => self.wl_ready && self.wl_power_mgr,
        }
    }

    fn dpms(&self, on: bool) {
        if self.use_wlr() {
            self.wl.send(WlCmd::Power(on));
        } else {
            let arg = if on { "on" } else { "off" };
            std::thread::spawn(move || {
                if let Err(e) = std::process::Command::new("kscreen-doctor").args(["--dpms", arg]).status() {
                    eprintln!("n9-powerd: kscreen-doctor: {e}");
                }
            });
        }
    }

    fn set_screen_prop(&self, on: bool) {
        let old = self.shared.screen_on.swap(on, Ordering::Relaxed);
        if on && !old {
            if let Some(t) = &self.policy_thread {
                t.unpark();
            }
        }
        if old != on {
            props_changed(&self.session, &[("ScreenOn", Value::from(on))]);
        }
    }

    fn apply(&mut self, o: Out) {
        match o {
            Out::ScreenOff => {
                self.dpms(false);
                if self.cfg.zero_backlight_when_off {
                    if let Some(b) = &mut self.backlight {
                        b.apply_zero();
                    }
                } else if let Some(b) = &mut self.backlight {
                    b.apply_user();
                }
                self.set_screen_prop(false);
            }
            Out::ScreenOn => {
                if let Some(b) = &mut self.backlight {
                    b.apply_user();
                }
                self.dpms(true);
                self.set_screen_prop(true);
            }
            Out::Lock => self.lock_session(),
            Out::PowerKey => {
                emit(&self.session, "PowerKey", &());
                post_shell(&self.session, ShellJob::PowerMenu);
            }
            Out::Volume(d) => {
                emit(&self.session, "VolumeKey", &(d,));
                let _ = self.vol_tx.send(d);
            }
            Out::MuteRinger => emit(&self.session, "RingerSilence", &()),
            Out::Dim => {
                if let Some(b) = &mut self.backlight {
                    b.apply_dim(self.cfg.dim_percent);
                }
            }
            Out::Undim => {
                if let Some(b) = &mut self.backlight {
                    b.apply_user();
                }
            }
            Out::Brightness(delta) => {
                self.note_manual();
                if let Some(b) = &mut self.backlight {
                    let fr = b.nudge_percent(delta);
                    self.shared.set_brightness(fr);
                    props_changed(&self.session, &[("Brightness", Value::from(fr))]);
                    post_shell(&self.session, ShellJob::Osd("brightness", fr));
                } else {
                    let mut level = brightness_estimate(self.shared.brightness(), delta);
                    if self.light.saver {
                        level = level.min(policy::SAVER_BRIGHTNESS_CAP);
                    }
                    self.shared.set_brightness(level);
                    props_changed(&self.session, &[("Brightness", Value::from(level))]);
                    post_shell(&self.session, ShellJob::Osd("brightness", level));
                }
            }
            Out::RearmIdle => self.wl.send(WlCmd::Rearm),
        }
    }

    fn run_logind(&self, method: &str, arg: bool) {
        if let Err(e) = self.logind().and_then(|p| p.call::<_, _, ()>(method, &(arg,))) {
            eprintln!("n9-powerd: logind {method}: {e}");
        }
    }

    /// Ручная доля держится, пока люкс не уйдёт заметно. Поколение отсекает уже прочитанный замер.
    fn note_manual(&mut self) {
        let next = self.gen.load(Ordering::Relaxed).wrapping_add(1);
        self.gen.store(next, Ordering::Relaxed);
        policy::note_manual(&mut self.light);
    }

    /// Запись доли без OSD: конфиг и автояркость. Потолок экономии применяет подсветка.
    fn write_quiet(&mut self, fraction: f64) {
        if let Some(b) = &mut self.backlight {
            b.set_user_fraction(fraction);
            let fr = b.visible_fraction();
            self.shared.set_brightness(fr);
            props_changed(&self.session, &[("Brightness", Value::from(fr))]);
            return;
        }
        let mut fr = policy::clamp_fraction(fraction);
        if self.light.saver {
            fr = fr.min(policy::SAVER_BRIGHTNESS_CAP);
        }
        self.shared.set_brightness(fr);
        props_changed(&self.session, &[("Brightness", Value::from(fr))]);
    }

    /// Запись доли из автояркости или файла: плавно, без OSD. Ручные пути идут через write_quiet.
    fn write_smooth(&mut self, fraction: f64) {
        if let Some(b) = &mut self.backlight {
            b.set_user_fraction_smooth(fraction);
            let fr = b.visible_fraction();
            self.shared.set_brightness(fr);
            props_changed(&self.session, &[("Brightness", Value::from(fr))]);
            return;
        }
        self.write_quiet(fraction);
    }

    fn apply_light(&mut self, fx: Vec<LightEffect>) {
        for e in fx {
            match e {
                LightEffect::Idle(dim, off) => self.wl.send(WlCmd::SetIdle { dim_ms: dim, off_ms: off }),
                LightEffect::Cap(cap) => {
                    match cap {
                        Some(v) => eprintln!("n9-powerd: экономия батареи, потолок яркости {:.0}%", v * 100.0),
                        None => eprintln!("n9-powerd: экономия батареи выключена"),
                    }
                    if let Some(b) = &mut self.backlight {
                        b.set_cap(cap);
                        let fr = b.visible_fraction();
                        self.shared.set_brightness(fr);
                        props_changed(&self.session, &[("Brightness", Value::from(fr))]);
                    }
                }
                LightEffect::Write(f) => self.write_smooth(f),
            }
        }
    }

    pub fn run(mut self) {
        let t0 = Instant::now();
        let now = move || t0.elapsed().as_millis() as u64;
        let mut logic = Logic::new(LogicCfg { long_press_ms: self.cfg.long_press_ms, volume_step: self.cfg.volume_step as i32 });
        if let Some(b) = &self.backlight {
            self.shared.set_brightness(b.fraction());
        }
        self.shared.screen_on.store(true, Ordering::Relaxed);
        loop {
            let ramping = self.backlight.as_ref().is_some_and(|b| b.ramping());
            let msg = match (logic.deadline(), ramping) {
                (Some(d), false) => {
                    let wait = d.saturating_sub(now());
                    self.rx.recv_timeout(Duration::from_millis(wait))
                }
                (None, false) => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                (d, true) => {
                    let wait = d.map_or(RAMP_TICK_MS, |d| d.saturating_sub(now()).min(RAMP_TICK_MS));
                    self.rx.recv_timeout(Duration::from_millis(wait))
                }
            };
            let outs = match msg {
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(b) = &mut self.backlight {
                        b.ramp_tick();
                    }
                    // Логике Tick нужен только когда подошёл её срок, не на каждый шаг перехода.
                    match logic.deadline() {
                        Some(d) if d <= now() => logic.handle(now(), In::Tick),
                        _ => Vec::new(),
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Ok(Msg::Quit) => break,
                Ok(Msg::Key { key, value }) => logic.handle(now(), In::Key { key, value }),
                Ok(m @ (Msg::IdleDim | Msg::IdleOff)) => {
                    let inh = self.idle_inhibited();
                    logic.handle(now(), In::IdleInhibited(inh));
                    logic.handle(now(), if matches!(m, Msg::IdleDim) { In::IdleDim } else { In::IdleOff })
                }
                Ok(Msg::IdleResume) => logic.handle(now(), In::IdleResume),
                Ok(Msg::Call(c)) => {
                    eprintln!("n9-powerd: звонок: {c:?}");
                    logic.handle(now(), In::Call(c))
                }
                Ok(Msg::ScreenReported(on)) => {
                    self.set_screen_prop(on);
                    logic.handle(now(), In::ScreenReported(on))
                }
                Ok(Msg::WlReady { power_mgr, idle }) => {
                    eprintln!("n9-powerd: wayland готов: output-power={power_mgr}, idle-notify={idle}");
                    self.wl_ready = true;
                    self.wl_power_mgr = power_mgr;
                    Vec::new()
                }
                Ok(Msg::Ambient(a)) => {
                    let apply_lux = a.gen == self.gen.load(Ordering::Relaxed);
                    let incoming = AmbientIn {
                        dim_ms: a.dim_ms,
                        off_ms: a.off_ms,
                        saver: a.saver,
                        auto: a.auto,
                        brightness: a.brightness,
                        lux: a.lux,
                    };
                    let fx = policy::step_ambient(&mut self.light, incoming, apply_lux);
                    self.apply_light(fx);
                    Vec::new()
                }
                Ok(Msg::Cmd(c)) => match c {
                    Cmd::Lock => {
                        self.lock_session();
                        Vec::new()
                    }
                    Cmd::ScreenOff => logic.handle(now(), In::ReqScreen(false)),
                    Cmd::ScreenOn => logic.handle(now(), In::ReqScreen(true)),
                    Cmd::Suspend => {
                        if self.cfg.allow_suspend {
                            self.run_logind("Suspend", true);
                        }
                        Vec::new()
                    }
                    Cmd::Reboot => {
                        self.run_logind("Reboot", true);
                        Vec::new()
                    }
                    Cmd::PowerOff => {
                        self.run_logind("PowerOff", true);
                        Vec::new()
                    }
                    Cmd::SetBrightness(f) => {
                        self.note_manual();
                        self.write_quiet(f);
                        let fr = self.shared.brightness();
                        post_shell(&self.session, ShellJob::Osd("brightness", fr));
                        Vec::new()
                    }
                },
            };
            for o in outs {
                self.apply(o);
            }
        }
        // Выход: вернуть подсветку.
        if let Some(b) = &mut self.backlight {
            b.apply_user();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_parse() {
        assert_eq!(parse_volume("Volume: 0.45\n"), Some((0.45, false)));
        assert_eq!(parse_volume("Volume: 0.30 [MUTED]\n"), Some((0.30, true)));
        assert_eq!(parse_volume("garbage"), None);
    }

    #[test]
    fn osd_fraction_clamps_and_keeps_muted_level() {
        let (level, muted) = parse_volume("Volume: 0.30 [MUTED]\n").unwrap();
        assert!(muted);
        assert_eq!(osd_fraction(level), 0.30);
        assert_eq!(osd_fraction(0.0), 0.0);
        assert_eq!(osd_fraction(1.0), 1.0);
        assert_eq!(osd_fraction(1.7), 1.0);
        assert_eq!(osd_fraction(-0.2), 0.0);
        assert_eq!(osd_fraction(f64::NAN), 0.0);
        assert_eq!(osd_fraction(f64::INFINITY), 1.0);
        assert_eq!(osd_fraction(f64::NEG_INFINITY), 0.0);
    }

    #[test]
    fn shell_bus_names() {
        assert_eq!(SHELL_NAME, "org.n9.Shell1");
        assert_eq!(SHELL_PATH, "/org/n9/Shell");
    }

    fn close(got: f64, expect: f64) {
        assert!((got - expect).abs() < 1e-9, "{got} != {expect}");
    }

    #[test]
    fn optimistic_level_base_step_clamp_and_nan() {
        close(optimistic_level(None, 0), 0.5);
        close(optimistic_level(None, 10), 0.6);
        close(optimistic_level(None, -10), 0.4);
        close(optimistic_level(None, 100), 1.0);
        close(optimistic_level(None, -100), 0.0);
        close(optimistic_level(Some(0.45), 10), 0.55);
        close(optimistic_level(Some(0.40), 5), 0.45);
        close(optimistic_level(Some(0.30), -5), 0.25);
        close(optimistic_level(Some(0.95), 10), 1.0);
        close(optimistic_level(Some(0.04), -10), 0.0);
        close(optimistic_level(Some(1.2), 0), 1.0);
        close(optimistic_level(Some(-0.2), 10), 0.0);
        close(optimistic_level(Some(f64::NAN), 10), 0.6);
        close(optimistic_level(Some(f64::INFINITY), -10), 0.4);
        close(optimistic_level(Some(f64::NEG_INFINITY), 10), 0.6);
        // Mute сюда не входит: оценка не обнуляет уровень из-за флага.
        let (level, muted) = parse_volume("Volume: 0.30 [MUTED]\n").unwrap();
        assert!(muted);
        close(level, 0.30);
    }

    #[test]
    fn brightness_estimate_stays_above_zero() {
        close(brightness_estimate(0.5, 10), 0.6);
        close(brightness_estimate(0.5, -10), 0.4);
        close(brightness_estimate(0.0, 10), 0.1);
        close(brightness_estimate(0.0, -10), BRIGHTNESS_FLOOR);
        close(brightness_estimate(0.05, -10), BRIGHTNESS_FLOOR);
        close(brightness_estimate(f64::NAN, 0), 0.5);
        assert!(brightness_estimate(0.0, -100) > 0.0);
        assert!(brightness_estimate(1.0, 50) <= 1.0);
    }
}
