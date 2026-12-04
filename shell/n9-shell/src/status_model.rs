//! Модель строки состояния Plasma Mobile: разбор текста, без отрисовки и без процессов.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rat {
    Off,
    Unknown,
    G2,
    G3,
    Lte,
    Nr,
}

impl Rat {
    /// Короткая подпись: "", "2G", "3G", "4G", "5G". Пустая для Off и Unknown.
    /// LTE на шильдике — «4G»; значок `4g_mobiledata` рисует другой файл.
    pub fn label(self) -> &'static str {
        match self {
            Rat::Off | Rat::Unknown => "",
            Rat::G2 => "2G",
            Rat::G3 => "3G",
            Rat::Lte => "4G",
            Rat::Nr => "5G",
        }
    }

    /// Имя Material Icons Round. Nr, Off и Unknown — без значка.
    pub fn rat_icon(self) -> Option<&'static str> {
        match self {
            Rat::Lte => Some("4g_mobiledata"),
            Rat::G3 => Some("3g_mobiledata"),
            Rat::G2 => Some("1x_mobiledata"),
            Rat::Nr | Rat::Off | Rat::Unknown => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarModel {
    pub time: String,             // "HH:MM"
    pub operator: String,         // может быть пустым
    pub rat: Rat,
    pub signal: u8,               // 0..=4
    pub wifi_on: bool,
    pub wifi_bars: u8,            // 0..=4, смысл только если wifi_on
    pub wifi_associated: bool,    // есть SSID
    pub bt: bool,
    pub battery_pct: i32,         // -1 если неизвестно
    pub charging: bool,
    pub silent: bool,             // без звука / muted
    pub alarm: bool,              // есть включённый будильник
    pub notif_icons: Vec<String>, // имена Material Icons, уже обрезанные до 3
    pub notif_count: u32,         // длина списка уведомлений, не число уникальных значков
}

impl BarModel {
    /// Детерминированный кадр для вёрстки и скриншотов.
    pub fn demo() -> Self {
        Self {
            time: "09:41".into(),
            operator: "MTS".into(),
            rat: Rat::Lte,
            signal: 4,
            wifi_on: true,
            wifi_bars: 3,
            wifi_associated: true,
            bt: true,
            battery_pct: 76,
            charging: true,
            silent: true,
            alarm: true,
            notif_icons: vec!["notifications".into(), "sms".into()],
            notif_count: 2,
        }
    }
}

/// 0..=100 → деления 0..=4. Формула `(q.clamp(0, 100) + 12) / 25`.
pub fn clamp_bars(q: i32) -> u8 {
    let q = q.clamp(0, 100);
    ((q + 12) / 25).min(4) as u8
}

/// Разбор stdout `mmcli -m any -K` (многострочный key:value).
///
/// Имя оператора для показа. mmcli и ModemManager при отсутствии данных отдают
/// заглушку «--» (или «-», «unknown») — это не имя, в шапке её не показываем.
pub fn clean_operator(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t.chars().all(|c| c == '-' || c == '—' || c == '–') || t.eq_ignore_ascii_case("unknown") {
        return String::new();
    }
    t.to_string()
}

/// Ищет `modem.3gpp.operator-name`, `modem.generic.signal-quality.value`
/// (0..100 → [`clamp_bars`]), `modem.generic.access-technologies`
/// (lte/4g → Lte, nr5g/5gnr/5g → Nr, umts/hspa/hsdpa/hsupa/wcdma/3g → G3,
/// edge/gprs/gsm/2g → G2). Несколько технологий: самая старшая (Nr > Lte > G3 > G2).
/// Нет ключей модема или пустой текст: rat Off, signal 0, operator пустой.
/// Модем есть, технология не распознана: Unknown.
pub fn parse_mmcli_k(text: &str) -> (String, Rat, u8) {
    let mut operator = String::new();
    let mut signal = 0u8;
    let mut saw_modem = false;
    let mut best = Rat::Off;

    for line in text.lines() {
        let Some((key, value)) = split_kv(line) else { continue };
        if key.starts_with("modem.") {
            saw_modem = true;
        }
        if key.starts_with("modem.3gpp.operator-name") {
            operator = clean_operator(value);
        } else if key.starts_with("modem.generic.signal-quality.value") {
            signal = clamp_bars(leading_i32(value));
        } else if is_access_tech_key(key) {
            for token in tech_tokens(value) {
                if let Some(rat) = rat_from_token(&token) {
                    if rat_rank(rat) > rat_rank(best) {
                        best = rat;
                    }
                }
            }
        }
    }

    if !saw_modem {
        return (String::new(), Rat::Off, 0);
    }
    let rat = if best == Rat::Off { Rat::Unknown } else { best };
    (operator, rat, signal)
}

/// Строка nmcli `-t -f ACTIVE,SIGNAL,SSID dev wifi`.
///
/// Первая строка с префиксом `yes:`: SIGNAL 0..100 → деления.
/// Нет `yes:` — `(false, 0, "")`.
/// `associated` = SSID не пустой (пустой SSID при `yes:` → false). `wifi_on` решает вызывающий.
pub fn parse_nm_wifi_line(block: &str) -> (bool, u8, String) {
    for line in block.lines() {
        let Some(rest) = line.trim().strip_prefix("yes:") else { continue };
        let (sig, ssid) = rest.split_once(':').unwrap_or((rest, ""));
        let bars = clamp_bars(leading_i32(sig.trim()));
        let ssid = unescape_nm(ssid).trim().to_string();
        return (!ssid.is_empty(), bars, ssid);
    }
    (false, 0, String::new())
}

/// Текст alarms.toml. true, если есть секция `[[alarm]]` со строкой `enabled = true`.
/// Битый toml не паникует: вернуть false. Без крейта toml — разбор по строкам.
pub fn alarm_armed(toml_text: &str) -> bool {
    let mut in_alarm = false;
    for raw in toml_text.lines() {
        let line = strip_hash_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = table_name(line) {
            in_alarm = line.starts_with("[[") && name == "alarm";
            continue;
        }
        if in_alarm && enabled_true(line) {
            return true;
        }
    }
    false
}

/// Имена значков уведомлений по app_name: sms/сообщ → "sms", telegram/chat → "chat",
/// mail/почт → "mail", phone/звон → "call", иначе "notifications".
/// Уникальные, порядок первого появления, не больше 3.
pub fn notif_icon_names(apps: &[impl AsRef<str>]) -> Vec<String> {
    let mut out = Vec::new();
    for app in apps {
        if out.len() == 3 {
            break;
        }
        let name = icon_for_app(app.as_ref());
        if !out.iter().any(|have| have == name) {
            out.push(name.to_string());
        }
    }
    out
}

fn rat_rank(rat: Rat) -> u8 {
    match rat {
        Rat::Nr => 4,
        Rat::Lte => 3,
        Rat::G3 => 2,
        Rat::G2 => 1,
        Rat::Off | Rat::Unknown => 0,
    }
}

fn rat_from_token(token: &str) -> Option<Rat> {
    match token {
        "nr5g" | "5gnr" | "5g" | "nr" => Some(Rat::Nr),
        "lte" | "4g" => Some(Rat::Lte),
        "umts" | "hspa" | "hsdpa" | "hsupa" | "wcdma" | "3g" => Some(Rat::G3),
        "edge" | "gprs" | "gsm" | "2g" => Some(Rat::G2),
        _ => None,
    }
}

fn tech_tokens(value: &str) -> impl Iterator<Item = String> + '_ {
    value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

fn is_access_tech_key(key: &str) -> bool {
    key.starts_with("modem.generic.access-technologies") && !key.contains(".length")
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once(':')?;
    Some((key.trim(), value.trim()))
}

fn leading_i32(value: &str) -> i32 {
    let value = value.trim();
    let end = value
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '-'))
        .map(|(i, _)| i)
        .unwrap_or(value.len());
    value[..end].parse().unwrap_or(0)
}

fn unescape_nm(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn strip_hash_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escape = false;
    for (i, c) in line.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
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

fn table_name(line: &str) -> Option<&str> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("[[") {
        let rest = rest.strip_suffix("]]")?.trim();
        if rest.is_empty() || rest.contains('[') || rest.contains(']') {
            return None;
        }
        return Some(rest);
    }
    if let Some(rest) = line.strip_prefix('[') {
        let rest = rest.strip_suffix(']')?.trim();
        if rest.is_empty() || rest.contains('[') || rest.contains(']') {
            return None;
        }
        return Some(rest);
    }
    None
}

fn enabled_true(line: &str) -> bool {
    let Some((key, value)) = line.split_once('=') else { return false };
    key.trim() == "enabled" && value.trim() == "true"
}

/// Живые поля, которых нет в снимке sys::Status: тип сети и включённый будильник.
/// На кадре N9_DUMP mmcli не запускается (radio = None, будильник только при N9_ALARM=1).
#[derive(Clone, Debug)]
pub struct LiveOverlay {
    pub radio: Option<(String, Rat, u8)>,
    pub alarm: bool,
}

pub fn live_overlay() -> LiveOverlay {
    if std::env::var_os("N9_DUMP").is_some() {
        return LiveOverlay { radio: None, alarm: std::env::var("N9_ALARM").ok().as_deref() == Some("1") };
    }
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    struct Cache {
        at: Instant,
        radio: Option<(String, Rat, u8)>,
        alarm: bool,
    }
    static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
    static BUSY: AtomicBool = AtomicBool::new(false);
    let now = Instant::now();
    let stale = match CACHE.lock() {
        Ok(guard) => match guard.as_ref() {
            Some(c) => now.saturating_duration_since(c.at) >= Duration::from_secs(30),
            None => true,
        },
        Err(_) => false,
    };
    // mmcli не на потоке кадра: зависший модем не должен остановить оболочку.
    if stale && BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        std::thread::spawn(|| {
            let radio = read_radio();
            let alarm = alarm_file_armed();
            if let Ok(mut guard) = CACHE.lock() {
                *guard = Some(Cache { at: Instant::now(), radio, alarm });
            }
            BUSY.store(false, Ordering::Release);
        });
    }
    match CACHE.lock() {
        Ok(guard) => match guard.as_ref() {
            Some(c) => LiveOverlay { radio: c.radio.clone(), alarm: c.alarm },
            None => LiveOverlay { radio: None, alarm: false },
        },
        Err(_) => LiveOverlay { radio: None, alarm: false },
    }
}

fn read_radio() -> Option<(String, Rat, u8)> {
    let out = std::process::Command::new("mmcli").args(["-m", "any", "-K"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (op, rat, sig) = parse_mmcli_k(&text);
    if rat == Rat::Off && op.is_empty() {
        None
    } else {
        Some((op, rat, sig))
    }
}

fn alarm_file_armed() -> bool {
    let dir = std::env::var("N9_CONFIG_DIR").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/.config/n9")
    });
    let text = std::fs::read_to_string(format!("{dir}/alarms.toml")).unwrap_or_default();
    alarm_armed(&text)
}

fn icon_for_app(app: &str) -> &'static str {
    let name = app.to_lowercase();
    if name.contains("sms") || name.contains("сообщ") {
        "sms"
    } else if name.contains("telegram") || name.contains("chat") {
        "chat"
    } else if name.contains("mail") || name.contains("почт") {
        "mail"
    } else if name.contains("phone") || name.contains("звон") {
        "call"
    } else {
        "notifications"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mmcli_lte_operator_quality() {
        let text = "\
modem.dbus-path : /org/freedesktop/ModemManager1/Modem/0
modem.3gpp.operator-name : MTS
modem.generic.signal-quality.value : 50
modem.generic.signal-quality.recent : yes
modem.generic.access-technologies.length : 1
modem.generic.access-technologies.value[1] : lte
";
        assert_eq!(parse_mmcli_k(text), ("MTS".into(), Rat::Lte, 2));
        assert_eq!(Rat::Lte.label(), "4G");
    }

    #[test]
    fn mmcli_nr_outranks_lte() {
        let separate = "\
modem.generic.access-technologies.length : 2
modem.generic.access-technologies.value[1] : lte
modem.generic.access-technologies.value[2] : nr5g
";
        assert_eq!(parse_mmcli_k(separate).1, Rat::Nr);

        let reversed = "\
modem.generic.access-technologies.value[1] : 5gnr
modem.generic.access-technologies.value[2] : lte
";
        assert_eq!(parse_mmcli_k(reversed).1, Rat::Nr);

        let one_line = "\
modem.3gpp.operator-name : Bee
modem.generic.access-technologies.value[1] : umts, lte, 5g
";
        assert_eq!(parse_mmcli_k(one_line), ("Bee".into(), Rat::Nr, 0));
        assert_eq!(Rat::Nr.label(), "5G");
    }

    #[test]
    fn mmcli_lower_rats_and_unknown() {
        let g3 = "modem.generic.access-technologies.value[1] : edge, wcdma\n";
        assert_eq!(parse_mmcli_k(g3).1, Rat::G3);
        let g2 = "modem.generic.access-technologies.value[1] : gsm\n";
        assert_eq!(parse_mmcli_k(g2).1, Rat::G2);
        assert_eq!(parse_mmcli_k("modem.generic.access-technologies.value[1] : hspa\n").1, Rat::G3);
        assert_eq!(parse_mmcli_k("modem.generic.access-technologies.value[1] : 4g\n").1, Rat::Lte);
        assert_eq!(parse_mmcli_k("modem.generic.access-technologies.value[1] : 2g\n").1, Rat::G2);

        let no_tech = "\
modem.generic.state : registered
modem.3gpp.operator-name :
modem.generic.signal-quality.value : 10
";
        assert_eq!(parse_mmcli_k(no_tech), (String::new(), Rat::Unknown, 0));
        assert_eq!(Rat::Unknown.label(), "");
        assert_eq!(Rat::Off.label(), "");
        assert_eq!(Rat::G2.label(), "2G");
        assert_eq!(Rat::G3.label(), "3G");
    }

    #[test]
    fn rat_icon_material() {
        assert_eq!(Rat::Lte.rat_icon(), Some("4g_mobiledata"));
        assert_eq!(Rat::G3.rat_icon(), Some("3g_mobiledata"));
        assert_eq!(Rat::G2.rat_icon(), Some("1x_mobiledata"));
        assert_eq!(Rat::Nr.rat_icon(), None);
        assert_eq!(Rat::Off.rat_icon(), None);
        assert_eq!(Rat::Unknown.rat_icon(), None);
    }

    #[test]
    fn operator_placeholder_dashes_hidden() {
        assert_eq!(clean_operator("--"), "");
        assert_eq!(clean_operator(" - "), "");
        assert_eq!(clean_operator(""), "");
        assert_eq!(clean_operator("MTS"), "MTS");
        let (op, _, _) = parse_mmcli_k("modem.3gpp.operator-name : --\nmodem.generic.signal-quality.value : 60\n");
        assert_eq!(op, "");
    }

    #[test]
    fn mmcli_empty_is_off() {
        assert_eq!(parse_mmcli_k(""), (String::new(), Rat::Off, 0));
        assert_eq!(parse_mmcli_k("\n  \n"), (String::new(), Rat::Off, 0));
        assert_eq!(parse_mmcli_k("error: couldn't find modem\n"), (String::new(), Rat::Off, 0));
    }

    #[test]
    fn wifi_yes_line() {
        let block = "no:40:Other\nyes:75:Home\nyes:10:Later\n";
        assert_eq!(parse_nm_wifi_line(block), (true, clamp_bars(75), "Home".into()));

        assert_eq!(parse_nm_wifi_line("yes:80:my\\:net\n"), (true, clamp_bars(80), "my:net".into()));
        assert_eq!(parse_nm_wifi_line("yes:40:\n"), (false, clamp_bars(40), String::new()));
        assert_eq!(parse_nm_wifi_line("no:90:X\n"), (false, 0, String::new()));
        assert_eq!(parse_nm_wifi_line(""), (false, 0, String::new()));
        assert_eq!(parse_nm_wifi_line("yes:0:Cafe\n"), (true, 0, "Cafe".into()));
    }

    #[test]
    fn alarm_enabled_true_and_false() {
        let armed = "\
[[alarm]]
hour = 7
enabled = false

[[alarm]]
label = \"утро\"
enabled = true
";
        assert!(alarm_armed(armed));

        assert!(!alarm_armed("[[alarm]]\nenabled = false\n"));
        assert!(!alarm_armed("enabled = true\n"));
        assert!(!alarm_armed("[[snooze]]\nenabled = true\n"));
        assert!(!alarm_armed("[alarm]\nenabled = true\n"));
        assert!(!alarm_armed("[[alarm]]\n# enabled = true\nenabled = false\n"));
        assert!(!alarm_armed("[[alarm]]\nenabled = \"true\"\n"));
        assert!(!alarm_armed(""));
        assert!(!alarm_armed("[[alarm\nenabled = true\n[[["));
        assert!(!alarm_armed("this is not toml {"));
    }

    #[test]
    fn notif_icons_capped_at_three() {
        let apps = ["SMS", "сообщения", "Telegram", "Почта", "phone", "Календарь"];
        assert_eq!(notif_icon_names(&apps), vec!["sms".to_string(), "chat".to_string(), "mail".to_string()]);
        assert_eq!(notif_icon_names(&["Звонки"]), vec!["call".to_string()]);
        assert_eq!(notif_icon_names(&["Weather"]), vec!["notifications".to_string()]);
        let empty: [&str; 0] = [];
        assert!(notif_icon_names(&empty).is_empty());
    }

    #[test]
    fn clamp_bars_bounds() {
        assert_eq!(clamp_bars(0), 0);
        assert_eq!(clamp_bars(12), 0);
        assert_eq!(clamp_bars(13), 1);
        assert_eq!(clamp_bars(100), 4);
        assert_eq!(clamp_bars(-5), 0);
        assert_eq!(clamp_bars(250), 4);
    }

    #[test]
    fn wifi_quality_five_steps() {
        // `(q.clamp(0, 100) + 12) / 25` уже даёт 5 ступеней, формулу не меняем.
        // Пороги: 0..=12 → 0, 13..=37 → 1, 38..=62 → 2, 63..=87 → 3, 88..=100 → 4.
        assert_eq!(clamp_bars(0), 0);
        assert_eq!(clamp_bars(13), 1);
        assert_eq!(clamp_bars(38), 2);
        assert_eq!(clamp_bars(63), 3);
        assert_eq!(clamp_bars(88), 4);
    }

    #[test]
    fn demo_frame() {
        let d = BarModel::demo();
        assert_eq!(d.time, "09:41");
        assert_eq!(d.operator, "MTS");
        assert_eq!(d.rat, Rat::Lte);
        assert_eq!(d.signal, 4);
        assert!(d.wifi_on && d.wifi_bars == 3 && d.wifi_associated && d.bt);
        assert_eq!(d.battery_pct, 76);
        assert!(d.charging && d.silent && d.alarm);
        assert_eq!(d.notif_icons, vec!["notifications".to_string(), "sms".to_string()]);
        assert_eq!(d.notif_count, 2);
    }
}
