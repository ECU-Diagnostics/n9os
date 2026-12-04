//! Предзапуск (C29): окна процессов, запущенных заранее, появляются скрытыми.
//!
//! Метка — переменная `N9_PRELAUNCH=<токен>` в окружении процесса-клиента. Её ставит
//! тот, кто запускает приложение заранее (n9-appd). Композитор узнаёт PID клиента из
//! `SO_PEERCRED` (credentials сокета, подделать нельзя) и читает `/proc/<pid>/environ`
//! один раз — при первом показе окна; результат кэшируется в data_map поверхности.
//!
//! Токен, а не просто флаг: дочерние процессы наследуют окружение. Пока токен не
//! «раскрыт», все окна с ним (главное, диалоги, окна дочерних процессов) скрыты.
//! Первая активация любого из них (оболочка через foreign-toplevel) раскрывает токен
//! навсегда: дальше все окна с ним — обычные.
//!
//! Скрытое окно: под всеми окнами, `minimized` + `hidden`, без анимации и фокуса,
//! не рисуется (значит, не получает frame callback и не тратит батарею). Для
//! foreign-toplevel его app_id идёт с префиксом [`APP_ID_PREFIX`]: оболочка не
//! показывает такие окна в задачах, но находит по ним «тёплое» приложение.

use std::sync::Mutex;

use smithay::reexports::wayland_server::{protocol::wl_surface::WlSurface, DisplayHandle, Resource};
use smithay::wayland::compositor::with_states;

pub const ENV_KEY: &str = "N9_PRELAUNCH";
/// Префикс app_id скрытого окна в zwlr-foreign-toplevel (контракт с n9-shell/src/prelaunch.rs).
pub const APP_ID_PREFIX: &str = "n9-prelaunch:";
/// Сколько раскрытых токенов помнить. Старые вытесняются: их процессы давно живут как обычные.
const REVEALED_CAP: usize = 256;
/// Больше не читаем: метка в начале окружения не нужна, но environ бывает большим.
const ENVIRON_MAX: usize = 256 * 1024;

static REVEALED: Mutex<Revealed> = Mutex::new(Revealed(Vec::new()));

/// Раскрытые токены (чистая логика, для тестов).
#[derive(Debug, Default)]
pub struct Revealed(Vec<String>);

impl Revealed {
    pub fn contains(&self, token: &str) -> bool {
        self.0.iter().any(|t| t == token)
    }
    pub fn reveal(&mut self, token: &str) {
        if self.contains(token) {
            return;
        }
        if self.0.len() >= REVEALED_CAP {
            self.0.remove(0);
        }
        self.0.push(token.to_string());
    }
    /// Окно с этим токеном (или без токена) скрыто?
    pub fn hides(&self, token: Option<&str>) -> bool {
        token.is_some_and(|t| !self.contains(t))
    }
}

/// Кэш метки клиента на поверхности: `None` — метки нет (или не прочесть).
struct Mark(Option<String>);

/// Значение `N9_PRELAUNCH` из содержимого `/proc/<pid>/environ`. Пустое и длинное — не метка.
pub fn token_from_environ(env: &[u8]) -> Option<String> {
    let key = format!("{ENV_KEY}=");
    env.split(|b| *b == 0).find_map(|kv| {
        let v = kv.strip_prefix(key.as_bytes())?;
        if v.is_empty() || v.len() > 64 {
            return None;
        }
        std::str::from_utf8(v).ok().map(str::to_string)
    })
}

fn read_environ(pid: i32) -> Option<Vec<u8>> {
    use std::io::Read;
    let f = std::fs::File::open(format!("/proc/{pid}/environ")).ok()?;
    let mut buf = Vec::new();
    f.take(ENVIRON_MAX as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn cached(surface: &WlSurface) -> Option<Option<String>> {
    with_states(surface, |s| s.data_map.get::<Mark>().map(|m| m.0.clone()))
}

fn token(surface: &WlSurface, dh: &DisplayHandle) -> Option<String> {
    if let Some(t) = cached(surface) {
        return t;
    }
    let t = surface
        .client()
        .and_then(|c| c.get_credentials(dh).ok())
        .filter(|cr| cr.pid > 0)
        .and_then(|cr| read_environ(cr.pid))
        .and_then(|env| token_from_environ(&env));
    let keep = t.clone();
    with_states(surface, |s| {
        s.data_map.insert_if_missing(|| Mark(keep));
    });
    t
}

/// Первый показ окна: прятать ли его. Заодно кэширует метку.
pub fn on_map(surface: &WlSurface, dh: &DisplayHandle) -> bool {
    let t = token(surface, dh);
    let hide = REVEALED.lock().map(|r| r.hides(t.as_deref())).unwrap_or(false);
    if hide {
        tracing::info!(token = t.as_deref().unwrap_or(""), "prelaunch: окно скрыто");
    }
    hide
}

/// Окно ещё скрыто (метка есть и не раскрыта). Только по кэшу: без `on_map` — false.
pub fn is_hidden(surface: &WlSurface) -> bool {
    if !surface.is_alive() {
        return false;
    }
    let t = cached(surface).flatten();
    REVEALED.lock().map(|r| r.hides(t.as_deref())).unwrap_or(false)
}

/// Активация окна: раскрыть его токен (все окна этого запуска становятся обычными).
pub fn reveal(surface: &WlSurface) {
    if !surface.is_alive() {
        return;
    }
    if let Some(t) = cached(surface).flatten() {
        if let Ok(mut r) = REVEALED.lock() {
            if !r.contains(&t) {
                tracing::info!(token = %t, "prelaunch: окно показано");
            }
            r.reveal(&t);
        }
    }
}

/// app_id для foreign-toplevel: у скрытого окна — с префиксом.
pub fn ftm_app_id(surface: &WlSurface, app_id: String) -> String {
    prefixed(is_hidden(surface), app_id)
}

pub fn prefixed(hidden: bool, app_id: String) -> String {
    if hidden {
        format!("{APP_ID_PREFIX}{app_id}")
    } else {
        app_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environ_token() {
        assert_eq!(token_from_environ(b"A=1\0N9_PRELAUNCH=abc12\0B=2\0").as_deref(), Some("abc12"));
        assert_eq!(token_from_environ(b"N9_PRELAUNCH=x").as_deref(), Some("x"));
        assert_eq!(token_from_environ(b"A=1\0N9_PRELAUNCH=\0"), None);
        assert_eq!(token_from_environ(b"XN9_PRELAUNCH=1\0"), None);
        assert_eq!(token_from_environ(b"N9_PRELAUNCHX=1\0"), None);
        assert_eq!(token_from_environ(b""), None);
        let long = format!("N9_PRELAUNCH={}\0", "a".repeat(65));
        assert_eq!(token_from_environ(long.as_bytes()), None);
    }

    #[test]
    fn hidden_until_revealed_then_forever_normal() {
        let mut r = Revealed::default();
        assert!(!r.hides(None), "без метки — обычное окно");
        assert!(r.hides(Some("t1")));
        r.reveal("t1");
        assert!(!r.hides(Some("t1")), "после показа — обычное навсегда");
        r.reveal("t1");
        assert_eq!(r.0.len(), 1);
        assert!(r.hides(Some("t2")), "другой запуск остаётся скрытым");
    }

    #[test]
    fn revealed_capped() {
        let mut r = Revealed::default();
        for i in 0..REVEALED_CAP + 5 {
            r.reveal(&format!("t{i}"));
        }
        assert_eq!(r.0.len(), REVEALED_CAP);
        assert!(!r.contains("t0"));
        assert!(r.contains(&format!("t{}", REVEALED_CAP + 4)));
    }

    #[test]
    fn prefix_only_when_hidden() {
        assert_eq!(prefixed(true, "org.kde.kalk".into()), "n9-prelaunch:org.kde.kalk");
        assert_eq!(prefixed(false, "org.kde.kalk".into()), "org.kde.kalk");
    }
}
