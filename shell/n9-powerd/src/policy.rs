//! Экономия батареи, автояркость и перечитывание power.toml.
//! Модем не трогаем. Ночной цвет и тема — не эта служба.
use crate::config::{self, Config};
use crate::msg::{Ambient, Msg};
use std::path::{Path, PathBuf};
use crate::dbus::Shared;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Потолок доли яркости, пока в battery-saver лежит `1`.
pub const SAVER_BRIGHTNESS_CAP: f64 = 0.40;
/// Потолок затемнения и гашения в режиме экономии, секунды. 0 в конфиге становится этим потолком.
const SAVER_DIM_S: u64 = 15;
const SAVER_OFF_S: u64 = 20;

/// `1` / `true` / старая строка `powersave = true`. Иначе выключено.
pub fn parse_saver(body: &str) -> bool {
    let t = body.trim();
    if t == "1" || t.eq_ignore_ascii_case("true") {
        return true;
    }
    t.lines().any(|l| l.split('#').next().unwrap_or("").trim().replace(' ', "") == "powersave=true")
}

pub fn read_saver(path: &Path) -> bool {
    std::fs::read_to_string(path).map(|s| parse_saver(&s)).unwrap_or(false)
}

/// (dim_ms, off_ms). 0 — это плечо не ставить. Экономия включает простой, даже если idle_enabled = false.
pub fn effective_idle(dim_s: u64, off_s: u64, idle_enabled: bool, saver: bool) -> (u32, u32) {
    if !idle_enabled && !saver {
        return (0, 0);
    }
    let (dim, off) = if saver {
        (if dim_s == 0 { SAVER_DIM_S } else { dim_s.min(SAVER_DIM_S) }, if off_s == 0 { SAVER_OFF_S } else { off_s.min(SAVER_OFF_S) })
    } else {
        (dim_s, off_s)
    };
    // Затемнение не может идти после гашения: при dim >= off берём половину off.
    let dim = if dim > 0 && off > 0 && dim >= off { (off / 2).max(1) } else { dim };
    (secs_to_ms(dim), secs_to_ms(off))
}

fn secs_to_ms(s: u64) -> u32 {
    u32::try_from(s.saturating_mul(1000)).unwrap_or(u32::MAX)
}

/// Доля 0.02..=1. Неконечное число — пол.
pub fn clamp_fraction(v: f64) -> f64 {
    if !v.is_finite() {
        0.02
    } else {
        v.clamp(0.02, 1.0)
    }
}

/// Люкс → доля. Узлы линейно, дальше 10000 — 1.0, отрицательное и NaN — как 0.
pub fn lux_to_fraction(lux: f64) -> f64 {
    const NODES: [(f64, f64); 6] = [(0.0, 0.08), (20.0, 0.20), (100.0, 0.40), (400.0, 0.62), (2000.0, 0.85), (10000.0, 1.0)];
    let lux = if lux.is_finite() { lux.max(0.0) } else { 0.0 };
    if lux >= NODES[5].0 {
        return NODES[5].1;
    }
    for w in NODES.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        if lux <= x1 {
            let t = (lux - x0) / (x1 - x0);
            return y0 + (y1 - y0) * t;
        }
    }
    1.0
}

/// Заметный уход: доля по кривой сдвинулась хотя бы на 0.05 или люкс — на 30.
/// Мелкий шум датчика ручную яркость не сбрасывает.
pub fn lux_noticeable(prev: f64, now: f64) -> bool {
    if !prev.is_finite() || !now.is_finite() {
        return true;
    }
    (now - prev).abs() >= 30.0 || (lux_to_fraction(prev) - lux_to_fraction(now)).abs() >= 0.05
}

/// `in_illuminance_input`, иначе raw × scale (нет scale — множитель 1). В iio не пишем.
pub fn lux_from_device(dir: &Path) -> Option<f64> {
    if let Some(v) = read_f64(&dir.join("in_illuminance_input")) {
        return Some(v.max(0.0));
    }
    let raw = read_f64(&dir.join("in_illuminance_raw"))?;
    let scale = read_f64(&dir.join("in_illuminance_scale")).unwrap_or(1.0);
    Some((raw * scale).max(0.0))
}

pub fn read_lux(devices: &Path) -> Option<f64> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(devices).ok()?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        if let Some(v) = lux_from_device(&d) {
            return Some(v);
        }
    }
    None
}

fn read_f64(path: &Path) -> Option<f64> {
    let s = std::fs::read_to_string(path).ok()?;
    let v: f64 = s.trim().parse().ok()?;
    v.is_finite().then_some(v)
}

#[derive(Clone, Debug)]
pub struct LightState {
    pub dim_ms: u32,
    pub off_ms: u32,
    pub saver: bool,
    pub auto: bool,
    pub hold: bool,
    pub anchor: Option<f64>,
    pub last_lux: Option<f64>,
    /// Последняя увиденная доля из файла. None — ключа нет.
    pub cfg_brightness: Option<f64>,
    /// Первое наблюдение файла уже было.
    pub seen_brightness: bool,
    /// Кнопка или SetBrightness: не затирать экран тем же значением из файла.
    pub manual: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct AmbientIn {
    pub dim_ms: u32,
    pub off_ms: u32,
    pub saver: bool,
    pub auto: bool,
    pub brightness: Option<f64>,
    pub lux: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightEffect {
    Idle(u32, u32),
    /// None — снять потолок.
    Cap(Option<f64>),
    /// Желаемая доля пользователя, до потолка экономии.
    Write(f64),
}

/// Ручной SetBrightness и кнопки яркости. Флаг auto не снимается.
pub fn note_manual(st: &mut LightState) {
    st.manual = true;
    if st.auto {
        st.hold = true;
        st.anchor = st.last_lux;
    }
}

/// `apply_lux` ложен у устаревшего замера (ручная правка уже увеличила поколение).
pub fn step_ambient(st: &mut LightState, a: AmbientIn, apply_lux: bool) -> Vec<LightEffect> {
    let mut fx = Vec::new();
    if a.dim_ms != st.dim_ms || a.off_ms != st.off_ms {
        st.dim_ms = a.dim_ms;
        st.off_ms = a.off_ms;
        fx.push(LightEffect::Idle(a.dim_ms, a.off_ms));
    }
    if a.saver != st.saver {
        st.saver = a.saver;
        fx.push(LightEffect::Cap(if a.saver { Some(SAVER_BRIGHTNESS_CAP) } else { None }));
    }
    if a.auto != st.auto {
        st.auto = a.auto;
        if !a.auto {
            st.hold = false;
            st.manual = false;
            // Доля из файла снова закон: следующее наблюдение её применяет.
            st.seen_brightness = false;
        }
    }
    if !st.auto {
        if !st.seen_brightness {
            st.seen_brightness = true;
            st.cfg_brightness = a.brightness;
            if !st.manual {
                if let Some(f) = a.brightness {
                    fx.push(LightEffect::Write(clamp_fraction(f)));
                }
            }
            st.manual = false;
            return fx;
        }
        if a.brightness != st.cfg_brightness {
            st.cfg_brightness = a.brightness;
            st.manual = false;
            if let Some(f) = a.brightness {
                fx.push(LightEffect::Write(clamp_fraction(f)));
            }
        }
        return fx;
    }
    if !apply_lux {
        return fx;
    }
    let Some(lux) = a.lux else { return fx };
    if st.hold {
        match st.anchor {
            None => {
                st.anchor = Some(lux);
                st.last_lux = Some(lux);
                return fx;
            }
            Some(anchor) if !lux_noticeable(anchor, lux) => {
                st.last_lux = Some(lux);
                return fx;
            }
            Some(_) => st.hold = false,
        }
    }
    st.last_lux = Some(lux);
    st.anchor = Some(lux);
    fx.push(LightEffect::Write(lux_to_fraction(lux)));
    fx
}

#[derive(Clone, PartialEq, Debug)]
pub struct Snap {
    dim_ms: u32,
    off_ms: u32,
    saver: bool,
    auto: bool,
    brightness: Option<f64>,
}

pub struct Cache {
    ready: bool,
    toml_stamp: Option<(SystemTime, u64)>,
    saver_stamp: Option<(SystemTime, u64)>,
    cfg: Config,
    saver: bool,
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()))
}

fn load_snap(cache: &mut Cache) -> Snap {
    let toml_path = config::config_dir().map(|d| d.join("power.toml"));
    let saver_path = config::config_dir().map(|d| d.join("battery-saver"));
    let toml_stamp = toml_path.as_ref().and_then(|p| stamp(p));
    let saver_stamp = saver_path.as_ref().and_then(|p| stamp(p));
    if !cache.ready || toml_stamp != cache.toml_stamp {
        cache.cfg = Config::load();
        cache.toml_stamp = toml_stamp;
    }
    if !cache.ready || saver_stamp != cache.saver_stamp {
        cache.saver = saver_path.as_ref().map(|p| read_saver(p)).unwrap_or(false);
        cache.saver_stamp = saver_stamp;
    }
    cache.ready = true;
    let (dim_ms, off_ms) = effective_idle(cache.cfg.dim_timeout_s, cache.cfg.off_timeout_s, cache.cfg.idle_enabled, cache.saver);
    Snap { dim_ms, off_ms, saver: cache.saver, auto: cache.cfg.auto_brightness, brightness: cache.cfg.brightness }
}

fn iio_root() -> PathBuf {
    std::env::var("N9_IIO_DEV").ok().filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/sys/bus/iio/devices"))
}

fn lux_changed(prev: Option<f64>, now: Option<f64>) -> bool {
    match (prev, now) {
        (None, None) => false,
        (None, Some(_)) | (Some(_), None) => true,
        (Some(a), Some(b)) => lux_noticeable(a, b),
    }
}

/// Итог одного оборота опроса.
#[derive(Debug, PartialEq)]
pub enum Tick {
    /// Экран погашен: ни файлов, ни датчика не трогать, ждать пробуждения.
    Park,
    /// Ничего нового.
    Quiet,
    Send(Snap, Option<f64>),
}

/// Один оборот: при погашенном экране — Park без единого чтения. `read` опрашивает датчик
/// только при включённой автояркости. После Park `prev` сбрасывайте: люкс устарел.
pub fn poll_tick(
    screen_on: bool,
    cache: &mut Cache,
    prev: &Option<(Snap, Option<f64>)>,
    mut read: impl FnMut() -> Option<f64>,
) -> Tick {
    if !screen_on {
        return Tick::Park;
    }
    let snap = load_snap(cache);
    let lux = if snap.auto { read() } else { None };
    let send = match prev {
        None => true,
        Some((p, pl)) => p != &snap || lux_changed(*pl, lux),
    };
    if send {
        Tick::Send(snap, lux)
    } else {
        Tick::Quiet
    }
}

/// Опрос раз в 2 с при включённом экране; при погашенном поток спит (park) до `unpark` из
/// контроллера. Шлёт сообщение, только если файл или люкс заметно изменились.
pub fn spawn_watcher(tx: Sender<Msg>, gen: Arc<AtomicU64>, shared: Arc<Shared>) -> Option<std::thread::Thread> {
    std::thread::Builder::new()
        .name("policy".into())
        .spawn(move || {
            let mut cache = Cache { ready: false, toml_stamp: None, saver_stamp: None, cfg: Config::default(), saver: false };
            let mut prev: Option<(Snap, Option<f64>)> = None;
            loop {
                match poll_tick(shared.screen_on.load(Ordering::Relaxed), &mut cache, &prev, || read_lux(&iio_root())) {
                    Tick::Park => {
                        prev = None;
                        std::thread::park();
                        continue;
                    }
                    Tick::Quiet => {}
                    Tick::Send(snap, lux) => {
                        let msg = Msg::Ambient(Ambient {
                            dim_ms: snap.dim_ms,
                            off_ms: snap.off_ms,
                            saver: snap.saver,
                            auto: snap.auto,
                            brightness: snap.brightness,
                            lux,
                            gen: gen.load(Ordering::Relaxed),
                        });
                        if tx.send(msg).is_err() {
                            return;
                        }
                        prev = Some((snap, lux));
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok()
        .map(|h| h.thread().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> LightState {
        LightState {
            dim_ms: 30_000,
            off_ms: 40_000,
            saver: false,
            auto: false,
            hold: false,
            anchor: None,
            last_lux: None,
            cfg_brightness: None,
            seen_brightness: false,
            manual: false,
        }
    }

    fn wrote(fx: &[LightEffect], expect: f64) {
        match fx {
            [LightEffect::Write(v)] => assert!((v - expect).abs() < 1e-9, "{v} != {expect}"),
            other => panic!("ожидалась одна запись яркости, пришло {other:?}"),
        }
    }

    #[test]
    fn saver_file_and_idle_caps() {
        assert!(parse_saver("1\n"));
        assert!(parse_saver("true"));
        assert!(parse_saver("powersave = true\n"));
        assert!(!parse_saver("0\n"));
        assert!(!parse_saver(""));
        assert!(!parse_saver("powersave = false\n"));
        assert_eq!(effective_idle(30, 40, true, false), (30_000, 40_000));
        assert_eq!(effective_idle(30, 40, false, false), (0, 0));
        assert_eq!(effective_idle(30, 40, false, true), (15_000, 20_000));
        assert_eq!(effective_idle(0, 0, true, true), (15_000, 20_000));
        assert_eq!(effective_idle(10, 100, true, true), (10_000, 20_000));
        // dim >= off: затемнение сдвигается на половину off, чтобы шло раньше гашения.
        assert_eq!(effective_idle(30, 12, true, false), (6_000, 12_000));
        assert_eq!(effective_idle(60, 60, true, false), (30_000, 60_000));
        assert_eq!(effective_idle(1, 1, true, false), (1_000, 1_000));
        assert_eq!(effective_idle(60, 0, true, false), (60_000, 0), "off=0: не гасить, dim как есть");
    }

    fn cache() -> Cache {
        Cache { ready: false, toml_stamp: None, saver_stamp: None, cfg: Config::default(), saver: false }
    }

    #[test]
    fn dark_screen_reads_nothing() {
        let mut reads = 0;
        let mut c = cache();
        assert_eq!(poll_tick(false, &mut c, &None, || { reads += 1; Some(5.0) }), Tick::Park);
        assert_eq!(reads, 0, "при погашенном экране датчик не опрашивается");
        assert!(!c.ready, "и конфиг не читается");
    }

    #[test]
    fn lit_screen_reads_sensor_only_with_auto() {
        let dir = std::env::temp_dir().join(format!("n9-pol-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("power.toml"), "auto_brightness = true\n").unwrap();
        std::env::set_var("N9_CONFIG_DIR", &dir);
        let mut reads = 0;
        let mut c = cache();
        let t = poll_tick(true, &mut c, &None, || { reads += 1; Some(50.0) });
        std::env::remove_var("N9_CONFIG_DIR");
        let _ = std::fs::remove_dir_all(&dir);
        match t {
            Tick::Send(s, Some(l)) => assert!(s.auto && l == 50.0),
            other => panic!("{other:?}"),
        }
        assert_eq!(reads, 1);
    }

    #[test]
    fn lux_curve_nodes_and_midpoint() {
        assert!((lux_to_fraction(0.0) - 0.08).abs() < 1e-9);
        assert!((lux_to_fraction(-5.0) - 0.08).abs() < 1e-9);
        assert!((lux_to_fraction(f64::NAN) - 0.08).abs() < 1e-9);
        assert!((lux_to_fraction(20.0) - 0.20).abs() < 1e-9);
        assert!((lux_to_fraction(10.0) - 0.14).abs() < 1e-9);
        assert!((lux_to_fraction(100.0) - 0.40).abs() < 1e-9);
        assert!((lux_to_fraction(400.0) - 0.62).abs() < 1e-9);
        assert!((lux_to_fraction(2000.0) - 0.85).abs() < 1e-9);
        assert!((lux_to_fraction(10000.0) - 1.0).abs() < 1e-9);
        assert!((lux_to_fraction(50000.0) - 1.0).abs() < 1e-9);
        assert!(!lux_noticeable(100.0, 110.0));
        assert!(lux_noticeable(100.0, 180.0));
        assert!(lux_noticeable(100.0, 40.0));
        assert!(lux_noticeable(10.0, 20.0));
        assert!(!lux_noticeable(10.0, 11.0));
    }

    #[test]
    fn lux_from_input_prefers_over_raw() {
        let dir = std::env::temp_dir().join(format!("n9-iio-{}-one", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dev = dir.join("iio:device0");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("in_illuminance_input"), "40\n").unwrap();
        std::fs::write(dev.join("in_illuminance_raw"), "1\n").unwrap();
        std::fs::write(dev.join("in_illuminance_scale"), "100\n").unwrap();
        assert_eq!(read_lux(&dir), Some(40.0));
        std::fs::remove_file(dev.join("in_illuminance_input")).unwrap();
        assert_eq!(read_lux(&dir), Some(100.0));
        std::fs::remove_file(dev.join("in_illuminance_scale")).unwrap();
        assert_eq!(read_lux(&dir), Some(1.0));
        let other = dir.join("iio:device1");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("in_illuminance_raw"), "-4\n").unwrap();
        // device0 сортируется раньше и уже даёт 1.
        assert_eq!(read_lux(&dir), Some(1.0));
        std::fs::remove_dir_all(&dev).unwrap();
        assert_eq!(read_lux(&dir), Some(0.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ambient_manual_hold_and_saver() {
        let mut s = st();
        let base = AmbientIn { dim_ms: 30_000, off_ms: 40_000, saver: false, auto: false, brightness: Some(0.5), lux: None };
        let fx = step_ambient(&mut s, base, true);
        wrote(&fx, 0.5);
        assert!(step_ambient(&mut s, base, true).is_empty(), "та же доля не пишется снова");

        let mut s = st();
        s.auto = true;
        let on = AmbientIn { auto: true, lux: Some(100.0), brightness: Some(0.2), ..base };
        let fx = step_ambient(&mut s, on, true);
        wrote(&fx, 0.40);
        note_manual(&mut s);
        assert!(s.hold);
        let same = step_ambient(&mut s, on, true);
        assert!(same.is_empty(), "люкс не ушёл");
        let moved = AmbientIn { lux: Some(400.0), ..on };
        let fx = step_ambient(&mut s, moved, true);
        wrote(&fx, 0.62);
        assert!(!s.hold);

        let stale = step_ambient(&mut s, AmbientIn { lux: Some(0.0), ..moved }, false);
        assert!(stale.is_empty(), "устаревший замер не затирает ручную долю");

        let saved = AmbientIn { saver: true, dim_ms: 15_000, off_ms: 20_000, ..moved };
        let fx = step_ambient(&mut s, saved, true);
        assert_eq!(fx[0], LightEffect::Idle(15_000, 20_000));
        assert_eq!(fx[1], LightEffect::Cap(Some(SAVER_BRIGHTNESS_CAP)));

        let off = AmbientIn { auto: false, saver: false, dim_ms: 30_000, off_ms: 40_000, brightness: Some(0.7), lux: None };
        let fx = step_ambient(&mut s, off, true);
        assert!(fx.contains(&LightEffect::Cap(None)));
        assert!(fx.contains(&LightEffect::Write(0.7)));
        assert!(!s.hold);

        let mut s = st();
        note_manual(&mut s);
        let fx = step_ambient(&mut s, base, true);
        assert!(!fx.iter().any(|e| matches!(e, LightEffect::Write(_))), "кнопка раньше файла не затирается");
        assert_eq!(s.cfg_brightness, Some(0.5));
        let next = AmbientIn { brightness: Some(0.25), ..base };
        let fx = step_ambient(&mut s, next, true);
        wrote(&fx, 0.25);
    }
}
