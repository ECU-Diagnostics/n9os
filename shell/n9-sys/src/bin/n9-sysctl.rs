//! Отладочный CLI для n9-sys. Только вызовы n9-sys; ничего лишнего.
use n9_sys::{audio, bluez, mm, nm, sysfs, upower, Config, Watcher};
use zbus::blocking::Connection;

fn usage() -> ! {
    eprintln!(
        "n9-sysctl <команда>
  status                      снимок состояния
  watch                       печатать изменения по событиям (Ctrl+C — выход)
  wifi on|off|scan|list|connect <ssid> [пароль]|forget <ssid>|disconnect
  wwan on|off
  bt on|off|scan-on|scan-off|list|pair|connect|disconnect|remove <адрес>
  modem                       оператор/сигнал/технология/SIM
  battery
  vol [get|set <0..1>|mute|unmute|toggle]
  bl [get|set <0..1>]         подсветка
  torch on|off"
    );
    std::process::exit(2)
}

fn sys() -> Connection {
    n9_sys::dbusutil::system().unwrap_or_else(|e| {
        eprintln!("нет системной шины: {e}");
        std::process::exit(1)
    })
}

fn ok<T, E: std::fmt::Display>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| {
        eprintln!("ошибка: {e}");
        std::process::exit(1)
    })
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let s = |i: usize| a.get(i).map(|x| x.as_str());
    match (s(0), s(1)) {
        (Some("status"), _) => {
            let w = ok(Watcher::start(Config { audio_events: false, ..Config::default() }));
            println!("{:#?}", w.snapshot());
        }
        (Some("watch"), _) => {
            let w = ok(Watcher::start(Config::default()));
            println!("{:#?}", w.snapshot());
            // демонстрация интеграции с poll(): ждём eventfd, а не таймер
            let mut pfd = libc::pollfd { fd: w.fd(), events: libc::POLLIN, revents: 0 };
            loop {
                let r = unsafe { libc::poll(&mut pfd, 1, -1) };
                if r > 0 {
                    if let Some(st) = w.drain() {
                        println!("--- обновление ---\n{st:#?}");
                    }
                }
            }
        }
        (Some("wifi"), Some("on")) => ok(nm::set_wifi_enabled(&sys(), true)),
        (Some("wifi"), Some("off")) => ok(nm::set_wifi_enabled(&sys(), false)),
        (Some("wifi"), Some("scan")) => ok(nm::request_scan(&sys())),
        (Some("wifi"), Some("list")) => {
            for ap in ok(nm::access_points(&sys())) {
                println!(
                    "{}{} {:>3}% {}{}",
                    if ap.active { "*" } else { " " },
                    if ap.secured { "🔒" } else { "  " },
                    ap.strength,
                    ap.ssid,
                    if ap.saved { "  [сохр.]" } else { "" }
                );
            }
        }
        (Some("wifi"), Some("connect")) => ok(nm::connect(&sys(), s(2).unwrap_or_else(|| usage()), s(3))),
        (Some("wifi"), Some("forget")) => println!("удалено профилей: {}", ok(nm::forget(&sys(), s(2).unwrap_or_else(|| usage())))),
        (Some("wifi"), Some("disconnect")) => ok(nm::disconnect(&sys())),
        (Some("wwan"), Some("on")) => ok(nm::set_wwan_enabled(&sys(), true)),
        (Some("wwan"), Some("off")) => ok(nm::set_wwan_enabled(&sys(), false)),
        (Some("bt"), Some("on")) => ok(bluez::set_powered(&sys(), true)),
        (Some("bt"), Some("off")) => ok(bluez::set_powered(&sys(), false)),
        (Some("bt"), Some("scan-on")) => ok(bluez::set_discovery(&sys(), true)),
        (Some("bt"), Some("scan-off")) => ok(bluez::set_discovery(&sys(), false)),
        (Some("bt"), Some("list")) => {
            for d in ok(bluez::devices(&sys())) {
                println!(
                    "{} {} {}{}{} rssi={:?}",
                    d.address,
                    d.name,
                    if d.connected { "[подкл]" } else { "" },
                    if d.paired { "[пара]" } else { "" },
                    if d.trusted { "[дов]" } else { "" },
                    d.rssi
                );
            }
        }
        (Some("bt"), Some("pair")) => ok(bluez::pair(&sys(), s(2).unwrap_or_else(|| usage()))),
        (Some("bt"), Some("connect")) => ok(bluez::connect(&sys(), s(2).unwrap_or_else(|| usage()))),
        (Some("bt"), Some("disconnect")) => ok(bluez::disconnect(&sys(), s(2).unwrap_or_else(|| usage()))),
        (Some("bt"), Some("remove")) => ok(bluez::remove(&sys(), s(2).unwrap_or_else(|| usage()))),
        (Some("modem"), _) => println!("{:#?}", mm::read(&sys())),
        (Some("battery"), _) => println!("{:#?}", upower::read(n9_sys::dbusutil::system().ok().as_ref())),
        (Some("vol"), None) | (Some("vol"), Some("get")) => println!("{:?}", audio::read()),
        (Some("vol"), Some("set")) => ok(audio::set_volume(s(2).and_then(|x| x.parse().ok()).unwrap_or_else(|| usage()))),
        (Some("vol"), Some("mute")) => ok(audio::set_mute(true)),
        (Some("vol"), Some("unmute")) => ok(audio::set_mute(false)),
        (Some("vol"), Some("toggle")) => ok(audio::toggle_mute()),
        (Some("bl"), None) | (Some("bl"), Some("get")) => println!("{:.3}", sysfs::brightness()),
        (Some("bl"), Some("set")) => ok(sysfs::set_brightness(s(2).and_then(|x| x.parse().ok()).unwrap_or_else(|| usage()))),
        (Some("torch"), Some("on")) => ok(sysfs::set_torch(true)),
        (Some("torch"), Some("off")) => ok(sysfs::set_torch(false)),
        _ => usage(),
    }
}
