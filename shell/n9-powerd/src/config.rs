//! Конфигурация ~/.config/n9/power.toml (все поля необязательны).
use serde::Deserialize;

#[derive(Debug, Clone)]
pub struct Config {
    /// Через сколько секунд простоя затемнять экран (0 = не затемнять).
    pub dim_timeout_s: u64,
    /// До какой доли (в %) от пользовательской яркости затемнять.
    pub dim_percent: u32,
    /// Через сколько секунд простоя гасить экран и блокировать (0 = никогда).
    pub off_timeout_s: u64,
    /// Порог долгого нажатия кнопки питания, мс.
    pub long_press_ms: u64,
    /// Шаг громкости, %.
    pub volume_step: u32,
    /// Разрешён ли метод Suspend() (сон ещё отлаживается — по умолчанию нет).
    pub allow_suspend: bool,
    /// "auto" | "wlr" | "kscreen".
    pub screen_backend: String,
    /// Писать 0 в подсветку при выключенном экране.
    pub zero_backlight_when_off: bool,
    /// Каталог подсветки (пусто = первый в /sys/class/backlight).
    pub backlight: String,
    /// Включить автоматическое затемнение/выключение по простою.
    pub idle_enabled: bool,
    /// Блокировать сессию до сна (delay-inhibitor + PrepareForSleep).
    /// false — не брать delay и не звать Lock; inhibitor кнопки питания поток берёт всё равно.
    pub lock_before_sleep: bool,
    /// Читать датчик освещённости и писать долю яркости. Ручной SetBrightness флаг не снимает.
    pub auto_brightness: bool,
    /// Доля из ключа `brightness`, уже в 0.02..=1. None — ключа нет или число неконечное.
    pub brightness: Option<f64>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            dim_timeout_s: 60,
            dim_percent: 30,
            off_timeout_s: 120,
            long_press_ms: 600,
            volume_step: 5,
            allow_suspend: false,
            screen_backend: "auto".into(),
            zero_backlight_when_off: true,
            backlight: String::new(),
            idle_enabled: true,
            lock_before_sleep: true,
            auto_brightness: false,
            brightness: None,
        }
    }
}

/// Каталог `~/.config/n9`. `N9_CONFIG_DIR`, если задан и не пуст, заменяет его целиком.
pub fn config_dir() -> Option<std::path::PathBuf> {
    if let Ok(d) = std::env::var("N9_CONFIG_DIR") {
        if !d.is_empty() {
            return Some(std::path::PathBuf::from(d));
        }
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.config")))?;
    Some(std::path::PathBuf::from(base).join("n9"))
}

impl Config {
    /// Опасные числа из toml. `allow_suspend` не меняется (дефолт false, явный true остаётся).
    /// Нет поля — serde default, в том числе `lock_before_sleep = true`.
    pub fn sanitize(mut self) -> Self {
        if self.long_press_ms < 200 {
            self.long_press_ms = 600;
        }
        if self.volume_step == 0 || self.volume_step > 50 {
            self.volume_step = 5;
        }
        if self.dim_percent > 100 {
            self.dim_percent = 30;
        }
        self
    }

    pub fn parse(s: &str) -> Result<Config, toml::de::Error> {
        let raw: Raw = toml::from_str(s)?;
        Ok(from_raw(raw).sanitize())
    }

    pub fn load() -> Config {
        let Some(path) = config_dir().map(|d| d.join("power.toml")) else {
            return Config::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(s) => match Config::parse(&s) {
                Ok(c) => c.sanitize(),
                Err(e) => {
                    eprintln!("n9-powerd: ошибка в {}: {e}; беру значения по умолчанию", path.display());
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }
}

/// Поля файла. Чужие ключи (theme, night_*, font_scale) serde отбрасывает.
#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    dim_timeout_s: Option<u64>,
    #[serde(default)]
    dim_percent: Option<u32>,
    #[serde(default)]
    off_timeout_s: Option<u64>,
    /// То же число, что `off_timeout_s`. Само по себе применяется, только если `off_timeout_s` нет.
    #[serde(default)]
    screen_timeout_secs: Option<u64>,
    #[serde(default)]
    long_press_ms: Option<u64>,
    #[serde(default)]
    volume_step: Option<u32>,
    #[serde(default)]
    allow_suspend: Option<bool>,
    #[serde(default)]
    screen_backend: Option<String>,
    #[serde(default)]
    zero_backlight_when_off: Option<bool>,
    #[serde(default)]
    backlight: Option<String>,
    #[serde(default)]
    idle_enabled: Option<bool>,
    #[serde(default)]
    lock_before_sleep: Option<bool>,
    #[serde(default)]
    auto_brightness: Option<bool>,
    #[serde(default)]
    brightness: Option<f64>,
}

fn from_raw(r: Raw) -> Config {
    let d = Config::default();
    let off_timeout_s = match (r.off_timeout_s, r.screen_timeout_secs) {
        (Some(o), _) => o,
        (None, Some(s)) => s,
        (None, None) => d.off_timeout_s,
    };
    let brightness = match r.brightness {
        Some(b) if b.is_finite() => Some(b.clamp(0.02, 1.0)),
        _ => None,
    };
    Config {
        dim_timeout_s: r.dim_timeout_s.unwrap_or(d.dim_timeout_s),
        dim_percent: r.dim_percent.unwrap_or(d.dim_percent),
        off_timeout_s,
        long_press_ms: r.long_press_ms.unwrap_or(d.long_press_ms),
        volume_step: r.volume_step.unwrap_or(d.volume_step),
        allow_suspend: r.allow_suspend.unwrap_or(false),
        screen_backend: r.screen_backend.unwrap_or(d.screen_backend),
        zero_backlight_when_off: r.zero_backlight_when_off.unwrap_or(d.zero_backlight_when_off),
        backlight: r.backlight.unwrap_or(d.backlight),
        idle_enabled: r.idle_enabled.unwrap_or(d.idle_enabled),
        lock_before_sleep: r.lock_before_sleep.unwrap_or(true),
        auto_brightness: r.auto_brightness.unwrap_or(false),
        brightness,
    }
}

/// Общий замок тестов, меняющих переменные окружения процесса.
#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.dim_timeout_s, 60);
        assert_eq!(c.off_timeout_s, 120);
        assert!(!c.allow_suspend);
        assert!(c.lock_before_sleep);
    }
    #[test]
    fn override_some() {
        let c = Config::parse("allow_suspend = true\noff_timeout_s = 60").unwrap();
        assert!(c.allow_suspend);
        assert_eq!(c.off_timeout_s, 60);
        assert_eq!(c.dim_percent, 30);
        assert!(c.lock_before_sleep);
    }
    #[test]
    fn lock_before_sleep_old_toml_and_override() {
        let old = Config::parse("off_timeout_s = 15\nidle_enabled = false").unwrap();
        assert!(old.lock_before_sleep);
        assert_eq!(old.off_timeout_s, 15);
        assert!(!old.idle_enabled);
        assert_eq!(old.dim_timeout_s, 60);
        let off = Config::parse("lock_before_sleep = false").unwrap();
        assert!(!off.lock_before_sleep);
        assert_eq!(off.dim_percent, 30);
        assert!(off.idle_enabled);
    }

    #[test]
    fn sanitize_bad_numbers_keeps_suspend_flag() {
        let d = Config::default().sanitize();
        assert_eq!(d.long_press_ms, 600);
        assert_eq!(d.volume_step, 5);
        assert_eq!(d.dim_percent, 30);
        assert!(!d.allow_suspend);
        assert!(d.lock_before_sleep);

        let bad = Config::parse("long_press_ms = 0\nvolume_step = 0\ndim_percent = 250\nallow_suspend = true").unwrap();
        assert_eq!(bad.long_press_ms, 600);
        assert_eq!(bad.volume_step, 5);
        assert_eq!(bad.dim_percent, 30);
        assert!(bad.allow_suspend);
        assert!(bad.lock_before_sleep);

        let edge = Config::parse("long_press_ms = 199\nvolume_step = 51\ndim_percent = 101").unwrap();
        assert_eq!(edge.long_press_ms, 600);
        assert_eq!(edge.volume_step, 5);
        assert_eq!(edge.dim_percent, 30);
        assert!(!edge.allow_suspend);

        let ok = Config::parse("long_press_ms = 200\nvolume_step = 50\ndim_percent = 100\nallow_suspend = false").unwrap();
        assert_eq!(ok.long_press_ms, 200);
        assert_eq!(ok.volume_step, 50);
        assert_eq!(ok.dim_percent, 100);
        assert!(!ok.allow_suspend);
        assert_eq!(ok.off_timeout_s, 120);
    }

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        super::test_env_lock()
    }

    #[test]
    fn load_sanitizes_file_and_garbage_stays_default() {
        let _lock = env_lock();
        struct Restore(Option<String>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                    None => std::env::remove_var("XDG_CONFIG_HOME"),
                }
            }
        }
        let dir = std::env::temp_dir().join(format!("n9-power-cfg-{}-sanitize", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("n9")).unwrap();
        let _restore = Restore(std::env::var("XDG_CONFIG_HOME").ok());
        let saved_n9 = std::env::var("N9_CONFIG_DIR").ok();
        std::env::remove_var("N9_CONFIG_DIR");
        std::env::set_var("XDG_CONFIG_HOME", &dir);

        std::fs::write(
            dir.join("n9/power.toml"),
            "long_press_ms = 0\nvolume_step = 99\ndim_percent = 400\n",
        )
        .unwrap();
        let c = Config::load();
        assert_eq!(c.long_press_ms, 600);
        assert_eq!(c.volume_step, 5);
        assert_eq!(c.dim_percent, 30);
        assert!(!c.allow_suspend);
        assert!(c.lock_before_sleep);
        assert_eq!(c.dim_timeout_s, 60);

        std::fs::write(dir.join("n9/power.toml"), "{{{{ not toml").unwrap();
        let g = Config::load();
        assert_eq!(g.dim_timeout_s, 60);
        assert_eq!(g.off_timeout_s, 120);
        assert_eq!(g.long_press_ms, 600);
        assert_eq!(g.volume_step, 5);
        assert!(!g.allow_suspend);
        assert!(g.lock_before_sleep);
        assert!(!g.auto_brightness);
        assert!(g.brightness.is_none());
        if let Some(v) = saved_n9 {
            std::env::set_var("N9_CONFIG_DIR", v);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_keys_do_not_break_parse() {
        let c = Config::parse(
            "theme = \"dark\"\nnight_color = true\nnight_temp = 3500\nfont_scale = 1.15\n\
             auto_brightness = true\nbrightness = 0.55\nscreen_timeout_secs = 90\n",
        )
        .unwrap();
        assert!(c.auto_brightness);
        assert_eq!(c.brightness, Some(0.55));
        // off_timeout_s в файле нет — берётся дубль screen_timeout_secs.
        assert_eq!(c.off_timeout_s, 90);
        assert!(!c.allow_suspend);
        assert!(c.lock_before_sleep);

        let both = Config::parse("off_timeout_s = 15\nscreen_timeout_secs = 90\nbrightness = 5\n").unwrap();
        assert_eq!(both.off_timeout_s, 15, "явный off_timeout_s важнее дубля");
        assert_eq!(both.brightness, Some(1.0));

        let low = Config::parse("brightness = 0.0\nauto_brightness = false\n").unwrap();
        assert_eq!(low.brightness, Some(0.02));
        assert!(!low.auto_brightness);

        let bad = Config::parse("brightness = nan\n").unwrap();
        assert!(bad.brightness.is_none());
    }

    #[test]
    fn load_honours_n9_config_dir() {
        let _lock = env_lock();
        let dir = std::env::temp_dir().join(format!("n9-power-cfg-{}-n9dir", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("power.toml"), "off_timeout_s = 7\nauto_brightness = true\n").unwrap();
        let saved = std::env::var("N9_CONFIG_DIR").ok();
        std::env::set_var("N9_CONFIG_DIR", &dir);
        let c = Config::load();
        match saved {
            Some(v) => std::env::set_var("N9_CONFIG_DIR", v),
            None => std::env::remove_var("N9_CONFIG_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(c.off_timeout_s, 7);
        assert!(c.auto_brightness);
        assert!(c.brightness.is_none());
    }
}
