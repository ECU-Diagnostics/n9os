//! Мелодия входящего (`pw-cat`) и кнопки динамика/микрофона.
//! Голос разговора включает n9-callaudiod сам. Сюда не тащим amixer, alsactl и q6voice.
//! Сигнал `org.n9.Power1.RingerSilence` на `/org/n9/Power` глушит мелодию этого входящего.
//! Файл `ringer`: `ring`, `vibrate`, `silent`. `N9_SILENT`, файл `silent` и MUTED сильнее.

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;

/// `ring` — мелодия и вибро, `vibrate` — только вибро, `silent` — тишина.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingerMode {
    Ring,
    Vibrate,
    Silent,
}

pub struct Ringer {
    child: Option<Child>,
    worker: Option<JoinHandle<()>>,
    vibrated: bool,
}

impl Ringer {
    pub fn new() -> Self {
        Self {
            child: None,
            worker: None,
            vibrated: false,
        }
    }

    /// Идемпотентно. Уже играет — ничего не делает.
    /// Идёт через `plan`: ring — вибро и `pw-cat`, vibrate — только вибро, silent — тишина.
    /// Под `cfg(test)` и при `N9_RING_DISABLE=1` процесс не порождается.
    pub fn start(&mut self) {
        if self.still_running() {
            return;
        }
        self.reap();
        let (play, buzz) = Self::plan(Self::mode());
        if buzz {
            self.buzz_once();
        }
        #[cfg(not(test))]
        if play && !ring_disabled() {
            self.spawn_player();
        }
        #[cfg(test)]
        let _ = play;
    }

    pub fn stop(&mut self) {
        self.reap();
        self.vibrated = false;
    }

    /// Истина ровно для [`RingerMode::Silent`].
    pub fn is_silent() -> bool {
        matches!(Self::mode(), RingerMode::Silent)
    }

    /// `N9_CONFIG_DIR/ringer`, иначе `$HOME/.config/n9/ringer`.
    /// После trim: `ring`, `vibrate`, `silent`. Иное и нет файла — Ring.
    /// `N9_SILENT=1`, `$HOME/.config/n9/silent` и MUTED сильнее файла.
    pub fn mode() -> RingerMode {
        if forced_silent() {
            RingerMode::Silent
        } else {
            ringer_file_mode()
        }
    }

    /// (играть pw-cat, вибро)
    pub fn plan(mode: RingerMode) -> (bool, bool) {
        match mode {
            RingerMode::Ring => (true, true),
            RingerMode::Vibrate => (false, true),
            RingerMode::Silent => (false, false),
        }
    }

    fn still_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    fn reap(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    fn buzz_once(&mut self) {
        if self.vibrated {
            return;
        }
        self.vibrated = true;
        #[cfg(not(test))]
        vibrate();
    }

    #[cfg(not(test))]
    fn spawn_player(&mut self) {
        let mut cmd = Command::new("pw-cat");
        cmd.args([
            "-p",
            "--format",
            "s16",
            "--rate",
            "16000",
            "--channels",
            "1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                report_pwcat(&e);
                return;
            }
        };
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return;
        };
        match std::thread::Builder::new()
            .name("n9-ring".into())
            .spawn(move || play_loop(stdin))
        {
            Ok(handle) => {
                self.child = Some(child);
                self.worker = Some(handle);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                report_pwcat(&e);
            }
        }
    }
}

impl Drop for Ringer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct CallRoute;

impl CallRoute {
    pub fn set_speaker(on: bool) -> Result<(), String> {
        call_audio("EnableSpeaker", on)
    }

    pub fn set_mute(on: bool) -> Result<(), String> {
        call_audio("MuteMic", on)
    }
}

/// Слушает сессионную шину. `N9_SESSION_BUS_ADDRESS` — только для теста на частной шине.
/// В канал падает `()` сразу после AddMatch (или если шины нет).
pub fn spawn_silence_watch(flag: Arc<AtomicBool>) -> Receiver<()> {
    spawn_silence_watch_at(flag, std::env::var("N9_SESSION_BUS_ADDRESS").ok())
}

pub fn spawn_silence_watch_at(flag: Arc<AtomicBool>, addr: Option<String>) -> Receiver<()> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("n9-silence".into()).spawn(move || {
        if let Err(e) = silence_loop(flag, addr.as_deref(), &tx) {
            eprintln!("n9-dialer: RingerSilence не слушаю: {e}");
            let _ = tx.send(());
        }
    });
    rx
}

fn silence_loop(flag: Arc<AtomicBool>, addr: Option<&str>, ready: &mpsc::Sender<()>) -> Result<(), String> {
    let conn = match addr.map(str::trim).filter(|a| !a.is_empty()) {
        Some(addr) => zbus::blocking::connection::Builder::address(addr)
            .map_err(|e| format!("адрес: {e}"))?
            .build()
            .map_err(|e| format!("шина: {e}"))?,
        None => zbus::blocking::Connection::session().map_err(|e| format!("сессия: {e}"))?,
    };
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.n9.Power1")
        .map_err(|e| format!("интерфейс: {e}"))?
        .member("RingerSilence")
        .map_err(|e| format!("сигнал: {e}"))?
        .path("/org/n9/Power")
        .map_err(|e| format!("путь: {e}"))?
        .build();
    let iter = zbus::blocking::MessageIterator::for_match_rule(rule, &conn, Some(16))
        .map_err(|e| format!("подписка: {e}"))?;
    let _ = ready.send(());
    for msg in iter {
        let Ok(msg) = msg else { break };
        let member = msg.header().member().map(|m| m.as_str().to_string());
        if member.as_deref() == Some("RingerSilence") {
            flag.store(true, Ordering::SeqCst);
        }
    }
    drop(conn);
    Ok(())
}

fn call_audio(method: &str, on: bool) -> Result<(), String> {
    let conn =
        zbus::blocking::Connection::session().map_err(|e| format!("сессионная шина: {e}"))?;
    let proxy = zbus::blocking::Proxy::new(
        &conn,
        "org.mobian_project.CallAudio",
        "/org/mobian_project/CallAudio",
        "org.mobian_project.CallAudio",
    )
    .map_err(|e| format!("n9-callaudiod: {e}"))?;
    let success: bool = proxy
        .call(method, &(on,))
        .map_err(|e| format!("{method}: {e}"))?;
    if success {
        Ok(())
    } else {
        Err(format!("{method}: success=false"))
    }
}

fn forced_silent() -> bool {
    if std::env::var("N9_SILENT").ok().as_deref() == Some("1") {
        return true;
    }
    if let Some(home) = std::env::var("HOME").ok().filter(|h| !h.is_empty()) {
        if std::path::Path::new(&home)
            .join(".config/n9/silent")
            .is_file()
        {
            return true;
        }
    }
    sink_muted()
}

fn ringer_path() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("N9_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return std::path::PathBuf::from(dir).join("ringer");
    }
    match std::env::var("HOME").ok().filter(|h| !h.is_empty()) {
        Some(home) => std::path::PathBuf::from(home).join(".config/n9/ringer"),
        None => std::path::PathBuf::from(".config/n9/ringer"),
    }
}

fn ringer_file_mode() -> RingerMode {
    let Ok(text) = std::fs::read_to_string(ringer_path()) else {
        return RingerMode::Ring;
    };
    match text.trim() {
        "ring" => RingerMode::Ring,
        "vibrate" => RingerMode::Vibrate,
        "silent" => RingerMode::Silent,
        other => {
            if !other.is_empty() {
                unknown_ringer();
            }
            RingerMode::Ring
        }
    }
}

/// Мусор в файле: одна строка, без содержимого.
fn unknown_ringer() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        eprintln!("ringer: незнакомый режим");
    });
}

fn sink_muted() -> bool {
    let Ok(out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .stdin(Stdio::null())
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    text.contains("MUTED") || err.contains("MUTED")
}

#[cfg(not(test))]
fn ring_disabled() -> bool {
    std::env::var("N9_RING_DISABLE").ok().as_deref() == Some("1")
}

#[cfg(not(test))]
fn report_pwcat(e: &impl std::fmt::Display) {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    let msg = e.to_string();
    ONCE.call_once(move || {
        eprintln!("n9-dialer: pw-cat не запустился: {msg}");
    });
}

/// Два коротких тона 440 Гц и пауза, сырой s16le 16 кГц моно.
#[cfg(not(test))]
fn ringtone_pcm() -> Vec<u8> {
    let mut out = Vec::with_capacity(16_000 * 2 * 3);
    push_tone(&mut out, 200);
    push_silence(&mut out, 200);
    push_tone(&mut out, 200);
    push_silence(&mut out, 1_600);
    out
}

#[cfg(not(test))]
fn push_tone(out: &mut Vec<u8>, ms: u32) {
    const RATE: u32 = 16_000;
    let n = (RATE / 1_000) * ms;
    let fade = (RATE / 1_000) * 8;
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        let env = if fade > 0 && i < fade {
            i as f32 / fade as f32
        } else if fade > 0 && n - i < fade {
            (n - i) as f32 / fade as f32
        } else {
            1.0
        };
        let sample = (s * env * 0.4 * i16::MAX as f32) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
}

#[cfg(not(test))]
fn push_silence(out: &mut Vec<u8>, ms: u32) {
    const RATE: u32 = 16_000;
    let bytes = ((RATE / 1_000) * ms) as usize * 2;
    out.resize(out.len() + bytes, 0);
}

#[cfg(not(test))]
fn play_loop(mut stdin: std::process::ChildStdin) {
    use std::io::Write;
    let pcm = ringtone_pcm();
    if pcm.is_empty() {
        return;
    }
    loop {
        if stdin.write_all(&pcm).is_err() {
            break;
        }
    }
}

/// Вибро только на телефоне: других путей sysfs нет, ошибки записи не важны.
#[cfg(not(test))]
fn vibrate() {
    const LED_DUR: &str = "/sys/class/leds/vibrator/duration";
    const LED_ACT: &str = "/sys/class/leds/vibrator/activate";
    const TIMED: &str = "/sys/class/timed_output/vibrator/enable";
    if std::path::Path::new(LED_DUR).exists() {
        let _ = std::fs::write(LED_DUR, "200");
        let _ = std::fs::write(LED_ACT, "1");
        return;
    }
    if std::path::Path::new(TIMED).exists() {
        let _ = std::fs::write(TIMED, "200");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_env_start_leaves_no_child() {
        // SAFETY: однопоточный тест. Гонка с другими тестами процесса допустима.
        unsafe {
            std::env::set_var("N9_SILENT", "1");
        }
        assert!(Ringer::is_silent());
        let mut r = Ringer::new();
        r.start();
        assert!(r.child.is_none());
        assert!(r.worker.is_none());
        drop(r);
    }
}
