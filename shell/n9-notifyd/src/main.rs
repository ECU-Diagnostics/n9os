use n9_notifyd::dbus::*;
use n9_notifyd::store::{Ev, Paths, Shared};
use std::sync::{mpsc, Arc};
use zbus::blocking::connection::Builder;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

const DEFAULT_SOUND: &str = "/usr/share/sounds/freedesktop/stereo/message.oga";

fn main() {
    let mut test_name = false;
    // Звук включён по умолчанию; pw-play — только если файл реально есть.
    let mut sound: Option<String> = Some(DEFAULT_SOUND.into());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--test-name" => test_name = true,
            "--sound" => sound = Some(DEFAULT_SOUND.into()),
            "--no-sound" => sound = None,
            "--sound-file" => match args.next() {
                Some(p) => sound = Some(p),
                None => {
                    eprintln!("n9-notifyd: --sound-file требует путь");
                    std::process::exit(2);
                }
            },
            "-h" | "--help" => {
                println!(
                    "n9-notifyd [--test-name] [--sound] [--no-sound] [--sound-file ФАЙЛ]\n  \
                     --test-name    занять org.n9.TestNotifications вместо org.freedesktop.Notifications\n  \
                     --sound        явно включить мелодию по умолчанию ({DEFAULT_SOUND})\n  \
                     --no-sound     не подставлять мелодию по умолчанию\n  \
                     --sound-file   играть указанный файл вместо мелодии по умолчанию\n  \
                     По умолчанию — {DEFAULT_SOUND}, если файл есть. sound-file и sound-name уведомления играют и без неё."
                );
                return;
            }
            other => {
                eprintln!("n9-notifyd: неизвестный аргумент {other}");
                std::process::exit(2);
            }
        }
    }
    let (tx, rx) = mpsc::channel::<Ev>();
    let shared = Arc::new(Shared::new(Paths::from_env(), tx, sound));
    let conn = match Builder::session()
        .and_then(|b| b.serve_at(FDO_PATH, Fdo(shared.clone())))
        .and_then(|b| b.serve_at(N9_PATH, N9(shared.clone())))
        .and_then(|b| b.build())
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("n9-notifyd: нет сессионной шины D-Bus: {e}");
            std::process::exit(1);
        }
    };
    let names: &[&str] =
        if test_name { &["org.n9.TestNotifications"] } else { &["org.freedesktop.Notifications", "org.n9.Notifications1"] };
    for name in names {
        match conn.request_name_with_flags(*name, RequestNameFlags::DoNotQueue.into()) {
            Ok(RequestNameReply::PrimaryOwner) | Ok(RequestNameReply::AlreadyOwner) => {}
            Ok(_) | Err(zbus::Error::NameTaken) => {
                eprintln!("n9-notifyd: имя {name} уже занято другим сервером (под Plasma это plasmashell). Для тестов: --test-name");
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("n9-notifyd: не удалось занять {name}: {e}");
                std::process::exit(1);
            }
        }
    }
    eprintln!("n9-notifyd: готов ({})", names.join(", "));

    let s2 = shared.clone();
    std::thread::spawn(move || s2.run_timers());

    // Рассыльщик сигналов (блокируется на канале — в простое не потребляет CPU).
    for ev in rx {
        let r = match ev {
            Ev::Closed(id, reason) => conn.emit_signal(None::<&str>, FDO_PATH, FDO_IFACE, "NotificationClosed", &(id, reason)),
            Ev::Action(id, key) => conn.emit_signal(None::<&str>, FDO_PATH, FDO_IFACE, "ActionInvoked", &(id, key)),
            Ev::Changed => conn.emit_signal(None::<&str>, N9_PATH, N9_IFACE, "Changed", &()),
            Ev::Popup(id) => conn.emit_signal(None::<&str>, N9_PATH, N9_IFACE, "Popup", &(id,)),
        };
        if let Err(e) = r {
            eprintln!("n9-notifyd: сигнал: {e}");
        }
    }
}
