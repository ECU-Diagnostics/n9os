//! n9-powerd — служба питания: кнопки, экран, подсветка, простой, org.n9.Power1.
mod backlight;
mod calls;
mod config;
mod ctl;
mod dbus;
mod input;
mod logic;
mod msg;
mod policy;
mod sleep;
mod wl;

use std::sync::atomic::AtomicU64;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

fn main() {
    let cfg = config::Config::load();
    eprintln!("n9-powerd {} старт, config: {cfg:?}", env!("CARGO_PKG_VERSION"));
    let (tx, rx) = channel::<msg::Msg>();

    let shared = Arc::new(dbus::Shared::default());
    let iface = dbus::Power { tx: Mutex::new(tx.clone()), shared: shared.clone(), allow_suspend: cfg.allow_suspend };
    let session = zbus::blocking::connection::Builder::session()
        .and_then(|b| b.name("org.n9.Power1"))
        .and_then(|b| b.serve_at(dbus::PATH, iface))
        .and_then(|b| b.build())
        .unwrap_or_else(|e| {
            eprintln!("n9-powerd: не удалось занять org.n9.Power1: {e}");
            std::process::exit(1);
        });
    let system = zbus::blocking::Connection::system().unwrap_or_else(|e| {
        eprintln!("n9-powerd: системная шина: {e}");
        std::process::exit(1);
    });
    sleep::spawn(system.clone(), cfg.lock_before_sleep);
    // Низкий заряд и «зарядка» — сигналы UPower, без опроса. Ошибка Notify не роняет демон.
    n9_sys::battery::spawn(system.clone(), session.clone());

    let found = input::spawn_all(&tx);
    if found == 0 {
        eprintln!("n9-powerd: кнопки не найдены (нет прав на /dev/input?)");
    }
    calls::spawn(tx.clone());
    let saver = policy::read_saver(&config::config_dir().map(|d| d.join("battery-saver")).unwrap_or_default());
    let (dim_ms, off_ms) = policy::effective_idle(cfg.dim_timeout_s, cfg.off_timeout_s, cfg.idle_enabled, saver);
    let wl = wl::spawn(tx.clone(), dim_ms, off_ms);

    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut sigs = signal_hook::iterator::Signals::new([signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT]).expect("signals");
            if sigs.forever().next().is_some() {
                let _ = tx.send(msg::Msg::Quit);
            }
        });
    }

    let mut backlight = backlight::Backlight::open(&cfg.backlight);
    if backlight.is_none() {
        eprintln!("n9-powerd: подсветка не найдена");
    } else if saver {
        if let Some(b) = &mut backlight {
            b.set_cap(Some(policy::SAVER_BRIGHTNESS_CAP));
        }
    }
    let gen = Arc::new(AtomicU64::new(0));
    shared.screen_on.store(true, std::sync::atomic::Ordering::Relaxed);
    let policy_thread = policy::spawn_watcher(tx.clone(), gen.clone(), shared.clone());
    let light = policy::LightState {
        dim_ms,
        off_ms,
        saver,
        auto: cfg.auto_brightness,
        hold: false,
        anchor: None,
        last_lux: None,
        cfg_brightness: None,
        seen_brightness: false,
        manual: false,
    };
    let vol_tx = ctl::spawn_volume_worker(session.clone(), cfg.volume_step);
    ctl::Ctl { cfg, rx, session, system, wl, backlight, shared, wl_power_mgr: false, wl_ready: false, vol_tx, light, gen, policy_thread }.run();
}
