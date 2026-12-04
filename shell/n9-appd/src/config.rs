//! Конфигурация `~/.config/n9os/appd.toml`. Все поля необязательны; нет файла — значения по умолчанию.
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub prelaunch: Prelaunch,
    pub freeze: Freeze,
    pub lmk: Lmk,
    pub priority: Priority,
    /// Приложения, которые демон не трогает вообще: ни заморозки, ни выгрузки, ни приоритетов.
    /// Телефония и звонки — здесь. Сравнение по id (см. `policy::id_matches`).
    pub never_touch: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Prelaunch {
    pub enabled: bool,
    /// Явный список (id .desktop или app_id). Пусто — самые частые по счётчику запусков.
    pub apps: Vec<String>,
    /// Сколько приложений держать «тёплыми» (при пустом `apps`).
    pub count: usize,
    /// Задержка после старта демона (сессии), с.
    pub delay_s: u64,
    /// Пауза между предзапусками, с.
    pub gap_s: u64,
    /// Повторно предзапускать после того, как тёплое приложение показали и закрыли.
    pub keep_warm: bool,
    /// Не предзапускать, если MemAvailable меньше, МБ.
    pub min_avail_mb: u64,
    /// Не предзапускать при заряде ниже (без зарядки), %.
    pub min_battery_pct: u32,
    /// Не больше стольких тёплых одновременно (4 ГБ ОЗУ).
    pub max_warm: usize,
    /// Не предзапускать, если PSI memory some avg10 не ниже, %.
    pub max_psi_some_pct: f64,
    /// После выгрузки по нехватке памяти не предзапускать столько секунд.
    pub after_kill_pause_s: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Freeze {
    pub enabled: bool,
    /// Фоновое приложение замораживается через столько секунд после ухода с переднего плана.
    pub after_s: u64,
    /// Тёплое (предзапущенное) — через столько секунд после первого кадра.
    pub warm_after_ready_s: u64,
    /// Если первый кадр так и не пришёл (оболочка не сообщила) — через столько секунд после запуска.
    pub warm_fallback_s: u64,
    /// Не замораживать (но выгружать можно): мессенджеры, навигация и т. п.
    pub never: Vec<String>,
    /// Не замораживать приложение, играющее звук (MPRIS Playing или активный поток PipeWire).
    pub skip_audio: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Lmk {
    pub enabled: bool,
    /// Выгружать, если MemAvailable меньше, МБ.
    pub min_avail_mb: u64,
    /// PSI memory `some avg10` выше, %.
    pub psi_some_pct: f64,
    /// PSI memory `full avg10` выше, %.
    pub psi_full_pct: f64,
    /// Не чаще одной выгрузки за столько секунд.
    pub cooldown_s: u64,
    /// SIGTERM → через столько секунд SIGKILL всей группе.
    pub kill_timeout_s: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Priority {
    pub enabled: bool,
    /// cpu.weight переднего плана (по умолчанию у systemd 100).
    pub fg_weight: u32,
    /// cpu.weight фоновых и тёплых.
    pub bg_weight: u32,
    /// cpu.uclamp.min переднего плана, % (0 — не трогать). Работает, если ядро с uclamp.
    pub fg_uclamp_min_pct: u32,
}

/// Встроенный список «не трогать никогда». Конфиг может только дополнять его (см. `Config::parse`):
/// телефония и звонки, будильник, оболочка, композитор, клавиатура, экран блокировки, службы сессии.
/// Запись с `*` на конце — префикс.
pub const PROTECTED: &[&str] = &[
    "org.kde.spacebar",
    "spacebar",
    "org.kde.phone.dialer",
    "plasma-dialer",
    "n9-dialer",
    "n9-sms",
    "n9-callaudiod",
    "callaudiod",
    "ModemManager",
    "org.freedesktop.ModemManager1",
    "org.kde.telephony*",
    "org.kde.callaudiod*",
    "n9-callui",
    "n9-alarm",
    "n9-clock",
    "org.kde.kclock",
    "n9-keyboard",
    "n9-shell",
    "n9-comp",
    "n9-lock",
    "n9-session",
    "n9-powerd",
    "n9-wakerd",
    "n9-notifyd",
    "n9-polkit",
    "n9-appd",
    // Терминалы: заморозка в фоне останавливает рабочие сессии.
    "org.kde.konsole",
    "konsole",
    "org.gnome.Ptyxis",
    "ptyxis",
    "org.kde.qmlkonsole",
    "qmlkonsole",
    "pipewire",
    "wireplumber",
];

impl Default for Config {
    fn default() -> Self {
        Config {
            prelaunch: Prelaunch::default(),
            freeze: Freeze::default(),
            lmk: Lmk::default(),
            priority: Priority::default(),
            never_touch: PROTECTED.iter().map(|s| s.to_string()).collect(),
        }
    }
}

/// Обязательный `never_touch`: телефония, окно звонка, будильник. Пользовательский
/// список в appd.toml его дополняет, а не заменяет.
impl Default for Prelaunch {
    fn default() -> Self {
        Prelaunch {
            enabled: true,
            apps: Vec::new(),
            count: 4,
            delay_s: 60,
            gap_s: 20,
            keep_warm: true,
            min_avail_mb: 1200,
            min_battery_pct: 20,
            max_warm: 2,
            max_psi_some_pct: 5.0,
            after_kill_pause_s: 300,
        }
    }
}

impl Default for Freeze {
    fn default() -> Self {
        Freeze {
            enabled: true,
            after_s: 10,
            warm_after_ready_s: 3,
            warm_fallback_s: 45,
            never: ["org.telegram.desktop", "telegram-desktop", "org.kde.neochat", "im.riot.Riot", "element-desktop", "org.kde.kclock"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            skip_audio: true,
        }
    }
}

impl Default for Lmk {
    fn default() -> Self {
        Lmk { enabled: true, min_avail_mb: 250, psi_some_pct: 25.0, psi_full_pct: 8.0, cooldown_s: 5, kill_timeout_s: 3 }
    }
}

impl Default for Priority {
    fn default() -> Self {
        Priority { enabled: true, fg_weight: 400, bg_weight: 50, fg_uclamp_min_pct: 10 }
    }
}

/// `~/.config/n9os`; `N9_APPD_CONFIG_DIR` заменяет целиком (для проверок).
pub fn config_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("N9_APPD_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("n9os"))
}

/// `~/.local/state/n9os` — счётчики запусков.
pub fn state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("n9os"))
}

impl Config {
    pub fn parse(s: &str) -> Result<Config, String> {
        let mut c: Config = toml::from_str(s).map_err(|e| e.to_string())?;
        // Встроенная защита не снимается конфигом.
        for p in PROTECTED {
            if !c.never_touch.iter().any(|x| x == p) {
                c.never_touch.push(p.to_string());
            }
        }
        Ok(c)
    }

    pub fn load() -> Config {
        let Some(p) = config_dir().map(|d| d.join("appd.toml")) else { return Config::default() };
        match std::fs::read_to_string(&p) {
            Ok(s) => Config::parse(&s).unwrap_or_else(|e| {
                eprintln!("n9-appd: {}: {e}; беру значения по умолчанию", p.display());
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_default() {
        let c = Config::parse("").unwrap();
        assert!(c.prelaunch.enabled && c.freeze.enabled && c.lmk.enabled);
        assert_eq!(c.prelaunch.count, 4);
        assert_eq!(c.prelaunch.min_avail_mb, 1200);
        assert_eq!(c.freeze.after_s, 10);
        assert!(c.never_touch.iter().any(|s| s == "org.kde.spacebar"));
    }

    #[test]
    fn partial_section_keeps_other_defaults() {
        let c = Config::parse("[prelaunch]\napps = [\"org.kde.kalk\"]\ndelay_s = 5\n[freeze]\nenabled = false\n").unwrap();
        assert_eq!(c.prelaunch.apps, vec!["org.kde.kalk"]);
        assert_eq!(c.prelaunch.delay_s, 5);
        assert_eq!(c.prelaunch.gap_s, 20);
        assert!(!c.freeze.enabled);
        assert_eq!(c.freeze.after_s, 10);
        assert_eq!(c.lmk.min_avail_mb, 250);
    }

    #[test]
    fn user_never_touch_extends_builtin() {
        let c = Config::parse("never_touch = [\"org.example.Mine\", \"n9-dialer\"]\n").unwrap();
        assert!(c.never_touch.iter().any(|s| s == "org.example.Mine"));
        for id in PROTECTED {
            assert_eq!(c.never_touch.iter().filter(|s| s == id).count(), 1, "{id}");
        }
        assert!(Config::default().never_touch.iter().any(|s| s == "n9-callui"));
        assert!(Config::default().never_touch.iter().any(|s| s == "n9-alarm"));
    }

    #[test]
    fn bad_toml_is_error() {
        assert!(Config::parse("[prelaunch\n").is_err());
    }

    #[test]
    fn config_cannot_unprotect() {
        let c = Config::parse("never_touch = [\"foo\"]\n").unwrap();
        assert!(c.never_touch.iter().any(|s| s == "foo"));
        for p in PROTECTED {
            assert!(c.never_touch.iter().any(|s| s == p), "{p}");
        }
        let c = Config::parse("never_touch = []\n").unwrap();
        assert!(crate::policy::listed(&c.never_touch, "ModemManager"));
        assert_eq!(c.prelaunch.max_warm, 2);
    }
}
