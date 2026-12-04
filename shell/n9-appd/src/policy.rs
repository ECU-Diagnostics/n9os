//! Политика без побочных эффектов: кого замораживать, кого выгружать, когда предзапускать.
//! Время — монотонные миллисекунды (`now`), чтобы всё проверялось тестами.
use crate::config::Config;

/// id для сравнения: как в имени scope у оболочки (`n9-shell/src/sys.rs::scope_unit`):
/// basename без `.desktop`, всё кроме `[A-Za-z0-9._:]` → `_`, регистр не важен.
pub fn norm(id: &str) -> String {
    let base = id.rsplit('/').next().unwrap_or(id);
    let base = base.strip_suffix(".desktop").unwrap_or(base);
    base.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':') { c.to_ascii_lowercase() } else { '_' }).collect()
}

/// Одно и то же приложение? app_id окна и id .desktop/scope бывают разными по форме:
/// `org.kde.kalk` ~ `kalk`, `org.kde.plasma-settings` ~ `org.kde.plasma_settings`, `firefox` ~ `org.mozilla.firefox`.
pub fn id_matches(a: &str, b: &str) -> bool {
    let (a, b) = (norm(a), norm(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let last = |s: &str| s.rsplit('.').next().unwrap_or("").to_string();
    // Короткое совпадает с последним компонентом длинного (reverse-DNS).
    (!a.contains('.') && last(&b) == a) || (!b.contains('.') && last(&a) == b)
}

/// Запись списка: точный id (`id_matches`) или префикс с `*` на конце (`org.kde.telephony*`).
pub fn entry_matches(entry: &str, id: &str) -> bool {
    match entry.strip_suffix('*') {
        Some(prefix) => !prefix.is_empty() && norm(id).starts_with(&norm(prefix)),
        None => id_matches(entry, id),
    }
}

pub fn listed(list: &[String], id: &str) -> bool {
    list.iter().any(|x| entry_matches(x, id))
}

/// Состояние приложения глазами политики.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct App {
    pub id: String,
    /// На переднем плане (сообщила оболочка).
    pub fg: bool,
    /// Предзапущено и ещё ни разу не показано.
    pub warm: bool,
    pub frozen: bool,
    /// Когда ушло с переднего плана (или появилось в фоне).
    pub bg_since: u64,
    /// Тёплое: когда запущено и когда пришёл первый кадр.
    pub spawned: u64,
    pub ready: Option<u64>,
    /// Последний раз было на переднем плане (0 — никогда).
    pub last_fg: u64,
    /// Память группы, байт.
    pub mem: u64,
}

/// Кандидат в заморозку без учёта звука (звук проверяется дороже и только для кандидатов).
pub fn should_freeze(a: &App, now: u64, cfg: &Config) -> bool {
    let f = &cfg.freeze;
    if !f.enabled || a.frozen || a.fg || listed(&cfg.never_touch, &a.id) || listed(&f.never, &a.id) {
        return false;
    }
    if a.warm {
        let by_ready = a.ready.is_some_and(|r| now >= r + f.warm_after_ready_s * 1000);
        return by_ready || now >= a.spawned + f.warm_fallback_s * 1000;
    }
    now >= a.bg_since + f.after_s * 1000
}

/// Пауза между «композитор, не шли этому клиенту» и самой заморозкой: события, уже лежащие
/// в сокете, клиент ещё успевает прочитать, а новые не появятся.
pub const QUIESCE_GRACE_MS: u64 = 300;

/// Шаг двухфазной заморозки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreezeStep {
    /// Сообщить композитору (клиент станет «тихим»).
    Announce,
    /// Композитор уже знает, ждём, пока уляжется.
    Wait,
    /// Можно писать cgroup.freeze.
    Freeze,
}

/// Фаза заморозки по моменту объявления композитору (`quiet_since`).
pub fn freeze_step(quiet_since: Option<u64>, now: u64) -> FreezeStep {
    match quiet_since {
        None => FreezeStep::Announce,
        Some(at) if now >= at + QUIESCE_GRACE_MS => FreezeStep::Freeze,
        Some(_) => FreezeStep::Wait,
    }
}

/// PID'ы для композитора: без повторов, по возрастанию.
pub fn merge_pids(groups: impl IntoIterator<Item = Vec<i32>>) -> Vec<i32> {
    let mut v: Vec<i32> = groups.into_iter().flatten().filter(|p| *p > 0).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Можно ли замораживать фон: оболочка сообщала передний план, и он (если не домашний экран) опознан среди приложений.
/// Иначе видимое окно приложения легко принять за фон и заморозить.
pub fn fg_trusted<'a>(known: bool, fg: Option<&str>, ids: impl IntoIterator<Item = &'a String>) -> bool {
    known && fg.is_none_or(|f| f.is_empty() || ids.into_iter().any(|k| id_matches(f, k)))
}

/// Не хватает памяти?
pub fn pressure(avail_mb: Option<u64>, psi: Option<(f64, f64)>, cfg: &Config) -> bool {
    let l = &cfg.lmk;
    if !l.enabled {
        return false;
    }
    avail_mb.is_some_and(|m| m < l.min_avail_mb) || psi.is_some_and(|(some, full)| some >= l.psi_some_pct || full >= l.psi_full_pct)
}

/// Жертва выгрузки: сначала тёплые (раньше запущенные — первыми), потом фоновые от самых давних,
/// играющие звук — в последнюю очередь. Передний план и `never_touch` — никогда.
pub fn pick_victim(apps: &[App], audio: &dyn Fn(&App) -> bool, cfg: &Config) -> Option<usize> {
    let mut best: Option<(usize, (u8, u64, u64))> = None;
    for (i, a) in apps.iter().enumerate() {
        if a.fg || listed(&cfg.never_touch, &a.id) {
            continue;
        }
        // Ключ: класс, затем «давность» (меньше — раньше), затем больше памяти — раньше.
        let key = if a.warm {
            (0, a.spawned, u64::MAX - a.mem)
        } else if audio(a) {
            (2, a.last_fg.max(a.bg_since), u64::MAX - a.mem)
        } else {
            (1, a.last_fg.max(a.bg_since), u64::MAX - a.mem)
        };
        if best.as_ref().is_none_or(|(_, k)| key < *k) {
            best = Some((i, key));
        }
    }
    best.map(|(i, _)| i)
}

/// Заряд: `Some((процент, на зарядке))`; `None` — батареи нет (стенд) — не мешает.
/// Кроме памяти и заряда: не больше `max_warm` тёплых одновременно и нет давления памяти (PSI some avg10).
pub fn prelaunch_allowed(avail_mb: Option<u64>, battery: Option<(u32, bool)>, psi: Option<(f64, f64)>, warm_now: usize, cfg: &Config) -> bool {
    let p = &cfg.prelaunch;
    if !p.enabled || warm_now >= p.max_warm || psi.is_some_and(|(some, _)| some >= p.max_psi_some_pct) {
        return false;
    }
    if avail_mb.is_none_or(|m| m < p.min_avail_mb) {
        return false;
    }
    !battery.is_some_and(|(pct, charging)| !charging && pct < p.min_battery_pct)
}

/// Список кандидатов: явный из конфига или самые частые (`usage` — уже отсортирован по убыванию).
pub fn candidates(cfg: &Config, usage: &[(String, u64)]) -> Vec<String> {
    let p = &cfg.prelaunch;
    if !p.apps.is_empty() {
        // Явный список тоже не может втянуть защищённое (телефония, оболочка, будильник).
        return p.apps.iter().filter(|a| !listed(&cfg.never_touch, a)).cloned().collect();
    }
    usage
        .iter()
        .filter(|(id, n)| *n > 0 && !listed(&cfg.never_touch, id))
        .take(p.count)
        .map(|(id, _)| id.clone())
        .collect()
}

/// Кого предзапустить следующим: первый кандидат, который не запущен, не тёплый
/// и (без keep_warm) ещё не предзапускался в этой сессии.
pub fn choose_prelaunch(cands: &[String], running: &[String], done: &[String], cfg: &Config) -> Option<String> {
    cands
        .iter()
        .find(|c| !running.iter().any(|r| id_matches(r, c)) && (cfg.prelaunch.keep_warm || !done.iter().any(|d| id_matches(d, c))))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::default()
    }
    fn app(id: &str) -> App {
        App { id: id.into(), ..Default::default() }
    }

    #[test]
    fn two_phase_freeze() {
        assert_eq!(freeze_step(None, 5000), FreezeStep::Announce);
        assert_eq!(freeze_step(Some(1000), 1000), FreezeStep::Wait);
        assert_eq!(freeze_step(Some(1000), 1000 + QUIESCE_GRACE_MS - 1), FreezeStep::Wait);
        assert_eq!(freeze_step(Some(1000), 1000 + QUIESCE_GRACE_MS), FreezeStep::Freeze);
    }

    #[test]
    fn merge_pids_sorted_unique() {
        assert_eq!(merge_pids([vec![30, 10], vec![10, 20, -1, 0]]), vec![10, 20, 30]);
        assert!(merge_pids(Vec::<Vec<i32>>::new()).is_empty());
    }

    #[test]
    fn ids() {
        assert!(id_matches("org.kde.kalk", "org.kde.kalk"));
        assert!(id_matches("org.kde.kalk", "kalk"));
        assert!(id_matches("kalk", "org.kde.kalk.desktop"));
        assert!(id_matches("org.kde.plasma-settings", "org.kde.plasma_settings"));
        assert!(id_matches("Firefox", "firefox"));
        assert!(!id_matches("org.kde.kalk", "org.kde.kclock"));
        assert!(!id_matches("org.kde.kalk", "org.gnome.kalk.extra"));
        assert!(!id_matches("", ""));
    }

    #[test]
    fn freeze_background_after_delay() {
        let c = cfg();
        let mut a = app("org.kde.kweather");
        a.bg_since = 1000;
        assert!(!should_freeze(&a, 10_999, &c));
        assert!(should_freeze(&a, 11_000, &c));
        a.fg = true;
        assert!(!should_freeze(&a, 99_000, &c), "передний план не замораживается");
        a.fg = false;
        a.frozen = true;
        assert!(!should_freeze(&a, 99_000, &c), "уже заморожено");
    }

    #[test]
    fn freeze_exceptions() {
        let c = cfg();
        let mut a = app("org.kde.spacebar");
        assert!(!should_freeze(&a, 99_000, &c), "телефонию не трогаем");
        a.id = "org.telegram.desktop".into();
        assert!(!should_freeze(&a, 99_000, &c), "мессенджер в freeze.never");
        let mut off = cfg();
        off.freeze.enabled = false;
        a.id = "org.kde.kalk".into();
        assert!(!should_freeze(&a, 99_000, &off));
    }

    #[test]
    fn freeze_warm_after_first_frame_or_fallback() {
        let c = cfg();
        let mut a = app("org.kde.kalk");
        a.warm = true;
        a.spawned = 0;
        assert!(!should_freeze(&a, 10_000, &c), "кадра ещё нет");
        a.ready = Some(10_000);
        assert!(!should_freeze(&a, 12_999, &c));
        assert!(should_freeze(&a, 13_000, &c));
        a.ready = None;
        assert!(should_freeze(&a, 45_000, &c), "запасной таймер");
    }

    #[test]
    fn pressure_thresholds() {
        let c = cfg();
        assert!(!pressure(Some(800), Some((1.0, 0.0)), &c));
        assert!(pressure(Some(200), None, &c));
        assert!(pressure(Some(800), Some((30.0, 0.0)), &c));
        assert!(pressure(Some(800), Some((5.0, 9.0)), &c));
        assert!(!pressure(None, None, &c));
        let mut off = cfg();
        off.lmk.enabled = false;
        assert!(!pressure(Some(1), None, &off));
    }

    #[test]
    fn victim_order() {
        let c = cfg();
        let none = |_: &App| false;
        let mut fg = app("firefox");
        fg.fg = true;
        fg.mem = 900 << 20;
        let mut old = app("org.kde.kweather");
        old.last_fg = 1_000;
        let mut recent = app("org.kde.kalk");
        recent.last_fg = 50_000;
        let mut warm = app("org.kde.kcalc");
        warm.warm = true;
        warm.spawned = 60_000;
        let tel = app("org.kde.spacebar");
        let apps = vec![fg.clone(), recent.clone(), old.clone(), warm.clone(), tel.clone()];
        assert_eq!(pick_victim(&apps, &none, &c), Some(3), "сначала тёплое");
        let apps = vec![fg.clone(), recent.clone(), old.clone(), tel.clone()];
        assert_eq!(pick_victim(&apps, &none, &c), Some(2), "потом самое давнее фоновое");
        let audio = |a: &App| a.id == "org.kde.kweather";
        assert_eq!(pick_victim(&apps, &audio, &c), Some(1), "играющее звук — в последнюю очередь");
        let apps = vec![fg, tel];
        assert_eq!(pick_victim(&apps, &none, &c), None, "передний план и телефония — никогда");
    }

    #[test]
    fn prelaunch_gates() {
        let c = cfg();
        assert!(prelaunch_allowed(Some(2000), Some((80, false)), None, 0, &c));
        assert!(!prelaunch_allowed(Some(1000), Some((80, false)), None, 0, &c), "мало памяти");
        assert!(!prelaunch_allowed(None, None, None, 0, &c));
        assert!(!prelaunch_allowed(Some(2000), Some((15, false)), None, 0, &c), "низкий заряд");
        assert!(prelaunch_allowed(Some(2000), Some((15, true)), None, 0, &c), "на зарядке можно");
        assert!(prelaunch_allowed(Some(2000), None, None, 0, &c), "без батареи (стенд)");
        assert!(!prelaunch_allowed(Some(2000), None, Some((6.0, 0.0)), 0, &c), "давление памяти (PSI)");
        assert!(prelaunch_allowed(Some(2000), None, Some((1.0, 0.0)), 1, &c));
        assert!(!prelaunch_allowed(Some(2000), None, Some((1.0, 0.0)), 2, &c), "не больше max_warm тёплых");
    }

    #[test]
    fn prelaunch_choice() {
        let mut c = cfg();
        let usage = vec![("org.kde.kalk".to_string(), 9), ("firefox".to_string(), 7), ("org.kde.spacebar".to_string(), 6), ("a".to_string(), 5), ("b".to_string(), 4), ("c".to_string(), 3), ("z".to_string(), 0)];
        let cands = candidates(&c, &usage);
        assert_eq!(cands, vec!["org.kde.kalk", "firefox", "a", "b"], "частые, без телефонии, не больше count");
        let running = vec!["kalk".to_string()];
        assert_eq!(choose_prelaunch(&cands, &running, &[], &c).as_deref(), Some("firefox"));
        c.prelaunch.keep_warm = false;
        assert_eq!(choose_prelaunch(&cands, &running, &["firefox".into()], &c).as_deref(), Some("a"));
        c.prelaunch.apps = vec!["org.kde.kweather".into()];
        assert_eq!(candidates(&c, &usage), vec!["org.kde.kweather"], "явный список важнее счётчика");
    }

    #[test]
    fn protected_never_touched() {
        let c = cfg();
        for id in [
            "ModemManager", "org.kde.telephony.callui", "org.kde.telephonyd", "org.kde.spacebar", "n9-callaudiod", "n9-dialer", "n9-sms",
            "n9-clock", "org.kde.kclock", "n9-keyboard", "n9-shell", "n9-comp", "n9-lock", "n9-session", "n9-powerd", "n9-wakerd", "n9-notifyd", "n9-appd",
        ] {
            let mut a = app(id);
            a.bg_since = 0;
            assert!(!should_freeze(&a, 999_000, &c), "{id} заморозить нельзя");
            assert_eq!(pick_victim(&[a], &|_| false, &c), None, "{id} выгружать нельзя");
            assert!(!candidates(&{ let mut x = cfg(); x.prelaunch.apps = vec![id.into()]; x }, &[]).iter().any(|_| true), "{id} предзапускать нельзя");
        }
        assert!(entry_matches("org.kde.telephony*", "org.kde.telephony.callui.desktop"));
        assert!(!entry_matches("org.kde.telephony*", "org.kde.kalk"));
        assert!(!entry_matches("*", "anything"), "голая звёздочка не работает");
    }

    #[test]
    fn fg_trust() {
        let ids = vec!["org.kde.kalk".to_string()];
        assert!(!fg_trusted(false, None, &ids), "оболочка ещё не сообщала");
        assert!(fg_trusted(true, None, &ids));
        assert!(fg_trusted(true, Some(""), &ids), "домашний экран");
        assert!(fg_trusted(true, Some("kalk"), &ids));
        assert!(!fg_trusted(true, Some("chromium-browser"), &ids), "окно не опознано — не гадаем");
    }
}
