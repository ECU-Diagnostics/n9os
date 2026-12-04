//! Громкость медиа (wpctl/pactl) и мелодия звонка.
//! Маршрут звонка (n9-callaudiod) не переключаем: ни move-sink-input, ни set-card-profile,
//! ни запись в soundwire, debugfs и /dev/snd.
//! Вибрация — только ключ `vibrate` в sound.toml. Sysfs мотора не пишем и не включаем.
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Четыре поля, которые собирает qa.rs литералом. Не расширять.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundConfig {
    pub media: f32,
    pub ring: f32,
    pub muted: bool,
    pub ringtone: String,
}

/// Каналы вне SoundConfig: уведомления, будильник, вибрация, имя выхода.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundExtra {
    pub notify: f32,
    pub alarm: f32,
    pub vibrate: bool,
    pub sink: String,
}

impl Default for SoundExtra {
    fn default() -> Self {
        Self { notify: 0.50, alarm: 0.60, vibrate: true, sink: "Динамик".into() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioSink {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug)]
pub struct Ringtone {
    pub name: String,
    pub path: String,
}

pub const CALL_ROUTE_MSG: &str = "Это маршрут звонка, его не меняю";
pub const NO_AUDIO_MSG: &str = "Нет данных о звуке";

const EXTS: [&str; 5] = ["ogg", "oga", "wav", "flac", "mp3"];
const DEFAULT_WPCTL: &str = "@DEFAULT_AUDIO_SINK@";
const DEFAULT_PACTL: &str = "@DEFAULT_SINK@";

pub fn parse_wpctl_volume(text: &str) -> (f32, bool) {
    for tok in text.split_whitespace() {
        let t = tok.trim_matches(|c: char| c == '[' || c == ']' || c == ',');
        if let Ok(v) = t.parse::<f32>() {
            let muted = text.contains("MUTED");
            return (v, muted);
        }
    }
    (0.0, false)
}

/// Имя или id содержит «call» / «voice» — это маршрут звонка, его не трогаем.
pub fn sink_is_call_route(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("call") || n.contains("voice")
}

pub fn parse_sound_toml(text: &str) -> SoundConfig {
    let mut cfg = SoundConfig { media: 0.40, ring: 0.70, muted: false, ringtone: String::new() };
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let key = k.trim();
        let val = v.trim();
        match key {
            "media" => {
                if let Some(n) = parse_unit(val) {
                    cfg.media = n;
                }
            }
            "ring" => {
                if let Some(n) = parse_unit(val) {
                    cfg.ring = n;
                }
            }
            "muted" => {
                if let Some(b) = parse_bool(val) {
                    cfg.muted = b;
                }
            }
            "ringtone" => cfg.ringtone = unquote(val),
            _ => {}
        }
    }
    cfg
}

/// notify/alarm/vibrate/sink. Лишние ключи, включая поля SoundConfig, пропускает.
pub fn parse_sound_extra(text: &str) -> SoundExtra {
    let mut extra = SoundExtra::default();
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let key = k.trim();
        let val = v.trim();
        match key {
            "notify" => {
                if let Some(n) = parse_unit(val) {
                    extra.notify = n;
                }
            }
            "alarm" => {
                if let Some(n) = parse_unit(val) {
                    extra.alarm = n;
                }
            }
            "vibrate" => {
                if let Some(b) = parse_bool(val) {
                    extra.vibrate = b;
                }
            }
            "sink" => {
                let name = unquote(val);
                if !name.is_empty() {
                    extra.sink = name;
                }
            }
            _ => {}
        }
    }
    extra
}

/// Только четыре поля SoundConfig. Дополнительные ключи дописывает [`format_sound_file`].
pub fn format_sound_toml(c: &SoundConfig) -> String {
    let media = c.media.clamp(0.0, 1.0);
    let ring = c.ring.clamp(0.0, 1.0);
    format!(
        "media = {media:.2}\nring = {ring:.2}\nmuted = {}\nringtone = \"{}\"\n",
        if c.muted { "true" } else { "false" },
        escape(&c.ringtone),
    )
}

pub fn format_sound_extra(e: &SoundExtra) -> String {
    let notify = e.notify.clamp(0.0, 1.0);
    let alarm = e.alarm.clamp(0.0, 1.0);
    format!(
        "notify = {notify:.2}\nalarm = {alarm:.2}\nvibrate = {}\nsink = \"{}\"\n",
        if e.vibrate { "true" } else { "false" },
        escape(&e.sink),
    )
}

/// toml целиком: четыре поля и notify/alarm/vibrate/sink.
pub fn format_sound_file(c: &SoundConfig, extra: &SoundExtra) -> String {
    let mut s = format_sound_toml(c);
    s.push_str(&format_sound_extra(extra));
    s
}

const SOUND_KEYS: [&str; 8] = ["media", "ring", "muted", "ringtone", "notify", "alarm", "vibrate", "sink"];

/// Вписывает свои ключи в уже существующий текст. Чужие строки остаются.
/// `vibrate` обновляется на месте: второго ключа (`vibration` и т.п.) нет.
pub fn merge_sound_file(existing: &str, c: &SoundConfig, extra: &SoundExtra) -> String {
    let mut seen = [false; SOUND_KEYS.len()];
    let mut out = String::new();
    for raw in existing.split_inclusive('\n') {
        let body = raw.trim_end_matches(['\n', '\r']);
        if let Some(key) = sound_key(body) {
            if let Some(i) = SOUND_KEYS.iter().position(|k| *k == key) {
                if !seen[i] {
                    out.push_str(&sound_line(key, c, extra));
                    out.push('\n');
                    seen[i] = true;
                }
                continue;
            }
        }
        out.push_str(body);
        if raw.ends_with('\n') {
            out.push('\n');
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for (i, key) in SOUND_KEYS.iter().enumerate() {
        if !seen[i] {
            out.push_str(&sound_line(key, c, extra));
            out.push('\n');
        }
    }
    out
}

fn sound_key(line: &str) -> Option<&str> {
    let line = strip_comment(line).trim();
    if line.is_empty() || line.starts_with('[') {
        return None;
    }
    let (k, _) = line.split_once('=')?;
    let key = k.trim();
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return None;
    }
    Some(key)
}

fn sound_line(key: &str, c: &SoundConfig, e: &SoundExtra) -> String {
    let src = match key {
        "media" | "ring" | "muted" | "ringtone" => format_sound_toml(c),
        "notify" | "alarm" | "vibrate" | "sink" => format_sound_extra(e),
        _ => return String::new(),
    };
    src.lines()
        .find(|line| line.split_once('=').is_some_and(|(k, _)| k.trim() == key))
        .unwrap_or("")
        .to_string()
}

pub fn sound_config_path() -> PathBuf {
    if let Ok(p) = std::env::var("N9_SOUND_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let mut p = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    p.push(".config");
    p.push("n9");
    p.push("sound.toml");
    p
}

pub fn load() -> (SoundConfig, SoundExtra) {
    match std::fs::read_to_string(sound_config_path()) {
        Ok(s) => (parse_sound_toml(&s), parse_sound_extra(&s)),
        Err(_) => (parse_sound_toml(""), parse_sound_extra("")),
    }
}

pub fn save(c: &SoundConfig, extra: &SoundExtra) -> Result<(), String> {
    let path = sound_config_path();
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    // Только toml. Мотор и sysfs не трогаем.
    std::fs::write(&path, merge_sound_file(&existing, c, extra)).map_err(|e| e.to_string())
}

pub fn list_ringtones() -> Vec<Ringtone> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/sounds/freedesktop/stereo"),
        PathBuf::from("/usr/share/sounds/alsa"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let mut p = PathBuf::from(home);
        p.push(".local/share/n9/ringtones");
        dirs.push(p);
    }
    let mut out = Vec::new();
    for dir in dirs {
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for ent in rd.flatten() {
            let path = ent.path();
            if !path.is_file() {
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !EXTS.contains(&ext.as_str()) {
                continue;
            }
            let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            out.push(Ringtone { name, path: path.to_string_lossy().into_owned() });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
    out
}

/// Куда ставить громкость медиа: id выбранного sink либо дефолт. Call/voice — ошибка, без команды.
pub fn media_target(sink_name: &str, sinks: &[AudioSink]) -> Result<String, String> {
    let name = sink_name.trim();
    if sink_is_call_route(name) {
        return Err(CALL_ROUTE_MSG.into());
    }
    if !name.is_empty() && name != "Динамик" {
        if let Some(s) = sinks.iter().find(|s| s.name == name || s.id == name) {
            return id_if_safe(s);
        }
    }
    if let Some(def) = sinks.iter().find(|s| s.is_default) {
        return id_if_safe(def);
    }
    Ok(DEFAULT_WPCTL.into())
}

fn id_if_safe(s: &AudioSink) -> Result<String, String> {
    if sink_is_call_route(&s.name) || sink_is_call_route(&s.id) {
        Err(CALL_ROUTE_MSG.into())
    } else {
        Ok(s.id.clone())
    }
}

/// Громкость и mute приёмника. `target` — id wpctl или `@DEFAULT_AUDIO_SINK@`.
pub fn apply_media_on(target: &str, v: f32, muted: bool) -> Result<(), String> {
    if sink_is_call_route(target) {
        return Err(CALL_ROUTE_MSG.into());
    }
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    let v = v.clamp(0.0, 1.0);
    let vol = format!("{v:.2}");
    let mute = if muted { "1" } else { "0" };
    let pactl_tgt = if target == DEFAULT_WPCTL || target == DEFAULT_PACTL { DEFAULT_PACTL } else { target };
    let pct = format!("{}%", (v * 100.0).round() as i32);
    match run("wpctl", &["set-volume", target, &vol]) {
        Ok(()) => run("wpctl", &["set-mute", target, mute]).map_err(RunErr::msg),
        Err(RunErr::Missing) => match run("pactl", &["set-sink-volume", pactl_tgt, &pct]) {
            Ok(()) => run("pactl", &["set-sink-mute", pactl_tgt, mute]).map_err(RunErr::msg),
            Err(RunErr::Missing) => Err("wpctl и pactl не найдены".into()),
            Err(e) => Err(e.msg()),
        },
        Err(e) => Err(e.msg()),
    }
}

/// Как раньше: дефолтный sink, не конкретный id.
pub fn apply_media(v: f32, muted: bool) -> Result<(), String> {
    apply_media_on(DEFAULT_WPCTL, v, muted)
}

/// `wpctl set-default <id>` только если имя не call/voice. Потоки не перемещает.
pub fn set_default_sink(id: &str, name: &str) -> Result<(), String> {
    if sink_is_call_route(name) || sink_is_call_route(id) {
        return Err(CALL_ROUTE_MSG.into());
    }
    if id.is_empty() || id == DEFAULT_WPCTL {
        return Err(NO_AUDIO_MSG.into());
    }
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    match run("wpctl", &["set-default", id]) {
        Ok(()) => Ok(()),
        Err(RunErr::Missing) => match run("pactl", &["set-default-sink", id]) {
            Ok(()) => Ok(()),
            Err(RunErr::Missing) => Err("wpctl и pactl не найдены".into()),
            Err(e) => Err(e.msg()),
        },
        Err(e) => Err(e.msg()),
    }
}

/// Громкость уже играющего потока с ролью notification/alert/alarm.
/// Не вызывает move-sink-input и не трогает sink/source звонка.
pub fn apply_role_volume(role: &str, volume: f32, sinks: &[AudioSink]) -> Result<(), String> {
    if !role_is_safe(role) {
        return Err(CALL_ROUTE_MSG.into());
    }
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    let text = match run_out("pactl", &["list", "sink-inputs"]) {
        Ok(t) => t,
        Err(RunErr::Missing) => return Ok(()),
        Err(e) => return Err(e.msg()),
    };
    let ids = role_volume_ids(&text, role, sinks);
    if ids.is_empty() {
        return Ok(());
    }
    let vol = format!("{}%", (volume.clamp(0.0, 1.0) * 100.0).round() as i32);
    let mut err: Option<String> = None;
    for id in ids {
        if let Err(e) = run("pactl", &["set-sink-input-volume", &id, &vol]) {
            match e {
                RunErr::Missing => {}
                other => err = Some(other.msg()),
            }
        }
    }
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

pub fn query_sinks() -> Result<Vec<AudioSink>, String> {
    if !crate::nav::mutations_allowed() {
        return Ok(Vec::new());
    }
    if let Ok(text) = run_out("wpctl", &["status"]) {
        let sinks = parse_wpctl_status_sinks(&text);
        if !sinks.is_empty() {
            return Ok(sinks);
        }
    }
    match run_out("pactl", &["list", "short", "sinks"]) {
        Ok(text) => {
            let mut sinks = parse_pactl_short_sinks(&text);
            if let Ok(def) = run_out("pactl", &["get-default-sink"]) {
                let def = def.trim();
                if !def.is_empty() {
                    for s in &mut sinks {
                        s.is_default = s.name == def || s.id == def;
                    }
                }
            }
            Ok(sinks)
        }
        Err(RunErr::Missing) => Ok(Vec::new()),
        Err(e) => Err(e.msg()),
    }
}

/// Блок Sinks из `wpctl status`. Источники и устройства не включает.
pub fn parse_wpctl_status_sinks(text: &str) -> Vec<AudioSink> {
    let mut out = Vec::new();
    let mut in_sinks = false;
    for raw in text.lines() {
        if let Some(name) = wpctl_section(raw) {
            if name == "Sinks" {
                in_sinks = true;
                continue;
            }
            if in_sinks {
                break;
            }
            continue;
        }
        if in_sinks {
            if let Some(s) = parse_wpctl_sink_line(raw) {
                out.push(s);
            }
        }
    }
    out
}

pub fn parse_pactl_short_sinks(text: &str) -> Vec<AudioSink> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut it = line.split_whitespace();
        let id = it.next().unwrap_or("");
        let name = it.next().unwrap_or("");
        if id.is_empty() || name.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        out.push(AudioSink { id: id.into(), name: name.into(), is_default: false });
    }
    out
}

fn role_is_safe(role: &str) -> bool {
    let l = role.trim().to_ascii_lowercase();
    if l.is_empty() || sink_is_call_route(&l) || l.contains("phone") {
        return false;
    }
    matches!(l.as_str(), "notification" | "alert" | "alarm")
}

struct StreamHit {
    id: String,
    sink: String,
    role: String,
}

fn role_volume_ids(text: &str, role: &str, sinks: &[AudioSink]) -> Vec<String> {
    if !role_is_safe(role) {
        return Vec::new();
    }
    parse_sink_inputs(text)
        .into_iter()
        .filter(|s| s.role.eq_ignore_ascii_case(role) && !stream_blocked(s, sinks))
        .map(|s| s.id)
        .collect()
}

fn stream_blocked(s: &StreamHit, sinks: &[AudioSink]) -> bool {
    if !role_is_safe(&s.role) || sink_is_call_route(&s.sink) || sink_is_call_route(&s.role) {
        return true;
    }
    // Нет записи в списке sink — не трогаем: поток может идти через маршрут звонка.
    let Some(known) = sinks.iter().find(|k| k.id == s.sink || k.name == s.sink) else {
        return true;
    };
    sink_is_call_route(&known.name) || sink_is_call_route(&known.id)
}

fn parse_sink_inputs(text: &str) -> Vec<StreamHit> {
    let mut out = Vec::new();
    let mut id = String::new();
    let mut sink = String::new();
    let mut role = String::new();
    let flush = |out: &mut Vec<StreamHit>, id: &mut String, sink: &mut String, role: &mut String| {
        if id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty() {
            out.push(StreamHit { id: id.clone(), sink: sink.clone(), role: role.clone() });
        }
        id.clear();
        sink.clear();
        role.clear();
    };
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("Sink Input #") {
            flush(&mut out, &mut id, &mut sink, &mut role);
            id = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            continue;
        }
        if let Some(rest) = line.strip_prefix("Sink:") {
            sink = rest.split_whitespace().next().unwrap_or("").to_string();
            continue;
        }
        if let Some(idx) = line.find("media.role") {
            let tail = &line[idx..];
            if let Some(q1) = tail.find('"') {
                let start = q1 + 1;
                if let Some(q2) = tail[start..].find('"') {
                    role = tail[start..start + q2].to_string();
                }
            }
        }
    }
    flush(&mut out, &mut id, &mut sink, &mut role);
    out
}

fn wpctl_section(raw: &str) -> Option<&str> {
    let t = raw.trim().trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    let (name, _) = t.split_once(':')?;
    let name = name.trim();
    if name.is_empty() || name.len() > 40 {
        return None;
    }
    let ok = name.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') && name.chars().next()?.is_ascii_uppercase();
    if ok { Some(name) } else { None }
}

fn parse_wpctl_sink_line(line: &str) -> Option<AudioSink> {
    let is_default = line.contains('*');
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'.' && i > start {
                let id = line[start..i].to_string();
                let rest = line[i + 1..].trim();
                let name = rest.split('[').next().unwrap_or(rest).trim().to_string();
                if name.is_empty() {
                    return None;
                }
                return Some(AudioSink { id, name, is_default });
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Один проигрыш через `pw-play` или `paplay`, без цикла.
pub fn preview_ringtone(path: &str) -> Result<(), String> {
    if path.is_empty() || path_forbidden(path) {
        return Err("Нет файла мелодии".into());
    }
    if !crate::nav::mutations_allowed() {
        return Err("Демо: проигрывание выключено".into());
    }
    for bin in ["pw-play", "paplay"] {
        match Command::new(bin).arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Проигрыватель не найден".into())
}

fn path_forbidden(path: &str) -> bool {
    let p = path.trim();
    p.starts_with("/dev/snd") || p.starts_with("/sys/kernel/debug") || p.contains("debugfs")
}

/// move-sink-input, set-card-profile, прямой доступ к snd/debugfs.
pub fn ctl_is_forbidden(args: &[&str]) -> bool {
    args.iter().any(|a| {
        let l = a.to_ascii_lowercase();
        l == "move-sink-input"
            || l == "set-card-profile"
            || l.contains("move-sink-input")
            || l.contains("set-card-profile")
            || l.starts_with("/dev/snd")
            || l.contains("/sys/kernel/debug")
            || l.contains("debugfs")
            || l.contains("ff-memless")
    })
}

enum RunErr {
    Missing,
    Failed(String),
}

impl RunErr {
    fn msg(self) -> String {
        match self {
            RunErr::Missing => "программа не найдена".into(),
            RunErr::Failed(s) => s,
        }
    }
}

fn run(bin: &str, args: &[&str]) -> Result<(), RunErr> {
    if ctl_is_forbidden(args) {
        return Err(RunErr::Failed(CALL_ROUTE_MSG.into()));
    }
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    match Command::new(bin).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status() {
        Ok(st) if st.success() => Ok(()),
        Ok(_) => Err(RunErr::Failed(format!("{bin} завершился с ошибкой"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(RunErr::Missing),
        Err(e) => Err(RunErr::Failed(e.to_string())),
    }
}

fn run_out(bin: &str, args: &[&str]) -> Result<String, RunErr> {
    if ctl_is_forbidden(args) {
        return Err(RunErr::Failed(CALL_ROUTE_MSG.into()));
    }
    if !crate::nav::mutations_allowed() {
        return Err(RunErr::Failed(NO_AUDIO_MSG.into()));
    }
    match Command::new(bin).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).output() {
        Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(_) => Err(RunErr::Failed(format!("{bin} завершился с ошибкой"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(RunErr::Missing),
        Err(e) => Err(RunErr::Failed(e.to_string())),
    }
}

fn parse_unit(val: &str) -> Option<f32> {
    val.parse::<f32>().ok().map(|n| n.clamp(0.0, 1.0))
}

fn parse_bool(val: &str) -> Option<bool> {
    match val {
        "true" | "True" | "TRUE" => Some(true),
        "false" | "False" | "FALSE" => Some(false),
        _ => None,
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut esc = false;
    for (i, c) in line.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
        } else if c == '#' {
            return &line[..i];
        }
    }
    line
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        unescape(&v[1..v.len() - 1])
    } else {
        v.to_string()
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpctl_volume() {
        let (v, m) = parse_wpctl_volume("Volume: 0.40");
        assert!((v - 0.40).abs() < 0.001);
        assert!(!m);
        let (v, m) = parse_wpctl_volume("Volume: 0.40 [MUTED]");
        assert!((v - 0.40).abs() < 0.001);
        assert!(m);
        let (v, m) = parse_wpctl_volume("Volume: 0.40 [MUTED]\n");
        assert!((v - 0.40).abs() < 0.001);
        assert!(m);
        assert_eq!(parse_wpctl_volume("garbage"), (0.0, false));
        assert_eq!(parse_wpctl_volume("MUTED"), (0.0, false));
    }

    #[test]
    fn toml_roundtrip() {
        let c = SoundConfig { media: 0.4, ring: 0.7, muted: true, ringtone: "a \"b\"".into() };
        let text = format_sound_toml(&c);
        assert!(text.contains("media = 0.40\n"));
        assert!(text.contains("ring = 0.70\n"));
        assert!(text.contains("muted = true\n"));
        let p = parse_sound_toml(&text);
        assert!((p.media - 0.4).abs() < 0.001);
        assert!((p.ring - 0.7).abs() < 0.001);
        assert!(p.muted);
        assert_eq!(p.ringtone, "a \"b\"");
        let quiet = parse_sound_toml(&format_sound_toml(&SoundConfig {
            media: 0.40,
            ring: 0.70,
            muted: false,
            ringtone: "/usr/share/sounds/freedesktop/stereo/phone-incoming-call.oga".into(),
        }));
        assert!(!quiet.muted);
        assert!((quiet.media - 0.40).abs() < 0.001);
        assert!(quiet.ringtone.ends_with("phone-incoming-call.oga"));
    }

    #[test]
    fn extra_keys_do_not_change_sound_config() {
        let cfg = SoundConfig { media: 0.4, ring: 0.7, muted: true, ringtone: "n9".into() };
        let extra = SoundExtra { notify: 0.5, alarm: 0.6, vibrate: false, sink: "Динамик".into() };
        let text = format_sound_file(&cfg, &extra);
        assert!(text.contains("notify = 0.50\n"));
        assert!(text.contains("alarm = 0.60\n"));
        assert!(text.contains("vibrate = false\n"));
        assert!(text.contains("sink = \"Динамик\"\n"));
        let back = parse_sound_toml(&text);
        assert!((back.media - 0.4).abs() < 0.001);
        assert!((back.ring - 0.7).abs() < 0.001);
        assert!(back.muted);
        assert_eq!(back.ringtone, "n9");
        let ex = parse_sound_extra(&text);
        assert!((ex.notify - 0.5).abs() < 0.001);
        assert!((ex.alarm - 0.6).abs() < 0.001);
        assert!(!ex.vibrate);
        assert_eq!(ex.sink, "Динамик");
        let ignored = parse_sound_toml("notify = 0.10\nalarm = 0.20\nvibrate = false\nsink = \"x\"\nmedia = 0.40\nmuted = true\n");
        assert!((ignored.media - 0.40).abs() < 0.001);
        assert!(ignored.muted);
        assert!((ignored.ring - 0.70).abs() < 0.001);
    }

    #[test]
    fn wpctl_status_call_sink_forbidden() {
        let text = "\
Audio
 ├─ Devices:
 │      40. Built-in Audio                      [alsa]
 ├─ Sinks:
 │  *   48. Speaker                             [vol: 0.40]
 │      62. voice-call                          [vol: 1.00]
 ├─ Sources:
 │      49. call-mic                            [vol: 1.00]
";
        let sinks = parse_wpctl_status_sinks(text);
        assert_eq!(sinks.len(), 2);
        assert_eq!(sinks[0].id, "48");
        assert_eq!(sinks[0].name, "Speaker");
        assert!(sinks[0].is_default);
        assert!(!sink_is_call_route(&sinks[0].name));
        assert_eq!(sinks[1].id, "62");
        assert_eq!(sinks[1].name, "voice-call");
        assert!(!sinks[1].is_default);
        assert!(sink_is_call_route(&sinks[1].name));
        assert!(sink_is_call_route("Call Audio"));
        assert!(sink_is_call_route("VOICE"));
        assert!(!sink_is_call_route("Динамик"));
        assert!(!sink_is_call_route(""));
    }

    #[test]
    fn pactl_short_and_media_target() {
        let text = "48\talsa_output.speaker\tPipeWire\tRUNNING\n62\talsa_output.voice-call\tPipeWire\tRUNNING\n";
        let mut sinks = parse_pactl_short_sinks(text);
        assert_eq!(sinks.len(), 2);
        assert!(sink_is_call_route(&sinks[1].name));
        sinks[0].is_default = true;
        assert_eq!(media_target("alsa_output.speaker", &sinks).unwrap(), "48");
        assert!(media_target("alsa_output.voice-call", &sinks).is_err());
        assert_eq!(media_target("Динамик", &sinks).unwrap(), "48");
        let call_default = vec![AudioSink { id: "7".into(), name: "Call".into(), is_default: true }];
        assert!(media_target("Динамик", &call_default).is_err());
        assert_eq!(media_target("Динамик", &[]).unwrap(), "@DEFAULT_AUDIO_SINK@");
    }

    #[test]
    fn role_volume_skips_call_route() {
        let text = "\
Sink Input #10
    Sink: 48
    Properties:
        media.role = \"notification\"
Sink Input #11
    Sink: 62
    Properties:
        media.role = \"alert\"
Sink Input #12
    Sink: 48
    Properties:
        media.role = \"phone\"
Sink Input #13
    Sink: 48
    Properties:
        media.role = \"alert\"
";
        let sinks = vec![
            AudioSink { id: "48".into(), name: "Speaker".into(), is_default: true },
            AudioSink { id: "62".into(), name: "voice-call".into(), is_default: false },
        ];
        assert_eq!(role_volume_ids(text, "notification", &sinks), vec!["10".to_string()]);
        assert_eq!(role_volume_ids(text, "alert", &sinks), vec!["13".to_string()]);
        assert!(role_volume_ids(text, "phone", &sinks).is_empty());
        assert!(ctl_is_forbidden(&["move-sink-input", "10", "48"]));
        assert!(ctl_is_forbidden(&["set-card-profile", "0", "voice-call"]));
        assert!(!ctl_is_forbidden(&["set-volume", "@DEFAULT_AUDIO_SINK@", "0.40"]));
        assert!(!ctl_is_forbidden(&["set-sink-input-volume", "10", "50%"]));
    }

    #[test]
    fn vibrate_merges_in_place_and_keeps_foreign_keys() {
        let cfg = SoundConfig { media: 0.4, ring: 0.7, muted: true, ringtone: "n9".into() };
        let extra = SoundExtra { notify: 0.5, alarm: 0.6, vibrate: false, sink: "Динамик".into() };
        assert_eq!(merge_sound_file("", &cfg, &extra), format_sound_file(&cfg, &extra));
        let existing = "\
# чужое
route = \"leave\"
media = 0.10
vibrate = true
foo = 1
";
        let text = merge_sound_file(existing, &cfg, &extra);
        assert!(text.contains("# чужое\n"));
        assert!(text.contains("route = \"leave\"\n"));
        assert!(text.contains("foo = 1\n"));
        assert!(text.contains("media = 0.40\n"));
        assert!(text.contains("vibrate = false\n"));
        assert!(!text.contains("vibration"));
        assert!(!text.contains("/sys"));
        assert!(!text.contains("ff-memless"));
        let vib: Vec<_> = text.lines().filter(|l| strip_comment(l).trim().starts_with("vibrate")).collect();
        assert_eq!(vib, ["vibrate = false"]);
        assert!(!parse_sound_extra(&text).vibrate);
        assert_eq!(parse_sound_toml(&text).ringtone, "n9");
        assert!(sink_is_call_route("voice-call"));
        assert!(sink_is_call_route("Call Audio"));
        assert!(!sink_is_call_route("Динамик"));
    }
}
