//! Громкость PipeWire. Выбор: `wpctl` для чтения/записи (он и так есть в системе, ~10 мс на вызов,
//! вызывается ТОЛЬКО по событию), события — долгоживущий `pactl subscribe` (pipewire-pulse), без таймеров.
//! Крейт `pipewire` не взят: тянет bindgen+libclang и заголовки SPA ради одного числа.
use crate::status::AudioStatus;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

const SINK: &str = "@DEFAULT_AUDIO_SINK@";

/// Разбор вывода `wpctl get-volume`: "Volume: 0.40 [MUTED]".
pub fn parse_volume(s: &str) -> Option<AudioStatus> {
    let v = s.split_whitespace().nth(1)?.parse::<f32>().ok()?;
    Some(AudioStatus { volume: v, muted: s.contains("MUTED") })
}

pub fn read() -> Option<AudioStatus> {
    let o = Command::new("wpctl").args(["get-volume", SINK]).stderr(Stdio::null()).output().ok()?;
    parse_volume(&String::from_utf8_lossy(&o.stdout))
}

fn run(args: &[&str]) -> std::io::Result<()> {
    let st = Command::new("wpctl").args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if st.success() { Ok(()) } else { Err(std::io::Error::other("wpctl завершился с ошибкой")) }
}

pub fn set_volume(v: f32) -> std::io::Result<()> {
    run(&["set-volume", SINK, &format!("{:.2}", v.clamp(0.0, 1.5))])
}
pub fn set_mute(m: bool) -> std::io::Result<()> {
    run(&["set-mute", SINK, if m { "1" } else { "0" }])
}
pub fn toggle_mute() -> std::io::Result<()> {
    run(&["set-mute", SINK, "toggle"])
}

/// Строка события `pactl subscribe`, относящаяся к громкости/выключению звука приёмника или к смене сервера.
pub fn is_volume_event(line: &str) -> bool {
    (line.contains("'change' on sink ") && !line.contains("sink-input")) || line.contains("'change' on server")
}

/// Запускает `pactl subscribe` и вызывает `cb` на каждое событие громкости (схлопывая пачки).
/// Если pactl нет или он завершился, повторяет попытку раз в 10 с (редкий путь: звуковой сервер ещё не поднялся).
pub fn listen(cb: impl Fn() + Send + 'static) {
    std::thread::spawn(move || loop {
        if let Ok(mut ch) = Command::new("pactl").arg("subscribe").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            let out = ch.stdout.take().unwrap();
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                for l in BufReader::new(out).lines().map_while(|l| l.ok()) {
                    if is_volume_event(&l) && tx.send(()).is_err() {
                        break;
                    }
                }
            });
            while rx.recv().is_ok() {
                // схлопнуть пачку событий при перетаскивании ползунка
                std::thread::sleep(std::time::Duration::from_millis(40));
                while rx.try_recv().is_ok() {}
                cb();
            }
            let _ = ch.wait();
        }
        std::thread::sleep(std::time::Duration::from_secs(10));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse() {
        assert_eq!(parse_volume("Volume: 0.40\n").unwrap(), AudioStatus { volume: 0.40, muted: false });
        assert!(parse_volume("Volume: 0.00 [MUTED]").unwrap().muted);
        assert!(parse_volume("").is_none());
    }
    #[test]
    fn events() {
        assert!(is_volume_event("Event 'change' on sink #52"));
        assert!(!is_volume_event("Event 'change' on sink-input #5"));
        assert!(!is_volume_event("Event 'new' on source #1"));
    }
}
