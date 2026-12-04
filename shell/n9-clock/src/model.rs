// Модель: будильники, состояние отложек и таймера, хранение, расчёт срабатывания.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DAYS_RU: [&str; 7] = ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"];
const DAY_KEYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

mod days_serde {
    use super::DAY_KEYS;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(m: &u8, s: S) -> Result<S::Ok, S::Error> {
        let v: Vec<&str> = (0..7).filter(|i| m >> i & 1 == 1).map(|i| DAY_KEYS[i]).collect();
        serde::Serialize::serialize(&v, s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
        let v: Vec<String> = Vec::deserialize(d)?;
        let mut m = 0u8;
        for s in v {
            if let Some(i) = DAY_KEYS.iter().position(|k| *k == s.to_lowercase()) {
                m |= 1 << i;
            }
        }
        Ok(m)
    }
}

fn d_true() -> bool {
    true
}
fn d_snooze() -> u32 {
    10
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Alarm {
    pub id: u32,
    pub hour: u8,
    pub minute: u8,
    /// Битовая маска дней: бит 0 = понедельник … бит 6 = воскресенье; 0 = однократно.
    #[serde(with = "days_serde", default)]
    pub days: u8,
    #[serde(default = "d_true")]
    pub enabled: bool,
    #[serde(default)]
    pub label: String,
    /// Путь к файлу мелодии; пусто = стандартная.
    #[serde(default)]
    pub sound: String,
    #[serde(default = "d_snooze")]
    pub snooze_min: u32,
    /// Короткий импульс при срабатывании. Старые toml без поля — включено.
    #[serde(default = "d_true")]
    pub vibrate: bool,
}

impl Alarm {
    pub fn new(id: u32, hour: u8, minute: u8) -> Self {
        Alarm {
            id,
            hour,
            minute,
            days: 0,
            enabled: true,
            label: String::new(),
            sound: String::new(),
            snooze_min: 10,
            vibrate: true,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct AlarmFile {
    #[serde(default, rename = "alarm")]
    alarms: Vec<Alarm>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snooze {
    pub id: u32,
    pub at: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct StateFile {
    #[serde(default, rename = "snooze")]
    snoozes: Vec<Snooze>,
}

/// Таймер: общий файл для приложения и демона.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TimerFile {
    /// Заданная длительность, сек.
    #[serde(default)]
    pub total: u32,
    /// Момент окончания (мс с эпохи), 0 — не идёт.
    #[serde(default)]
    pub end_ms: i64,
    /// Остаток на паузе (мс), 0 — нет паузы.
    #[serde(default)]
    pub left_ms: i64,
}

// ---------- пути и хранение ----------
pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("N9_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
            .join("n9")
    });
    base
}
fn write_atomic(name: &str, text: &str) {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join(format!(".{name}.tmp"));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(name));
    }
}
pub fn load_alarms() -> Vec<Alarm> {
    std::fs::read_to_string(config_dir().join("alarms.toml"))
        .ok()
        .and_then(|t| toml::from_str::<AlarmFile>(&t).ok())
        .map(|f| f.alarms)
        .unwrap_or_default()
}
pub fn save_alarms(a: &[Alarm]) {
    if let Ok(t) = toml::to_string(&AlarmFile { alarms: a.to_vec() }) {
        write_atomic("alarms.toml", &t);
    }
}
pub fn load_snoozes() -> Vec<Snooze> {
    std::fs::read_to_string(config_dir().join("alarm-state.toml"))
        .ok()
        .and_then(|t| toml::from_str::<StateFile>(&t).ok())
        .map(|f| f.snoozes)
        .unwrap_or_default()
}
pub fn save_snoozes(s: &[Snooze]) {
    if let Ok(t) = toml::to_string(&StateFile { snoozes: s.to_vec() }) {
        write_atomic("alarm-state.toml", &t);
    }
}
pub fn load_timer() -> TimerFile {
    std::fs::read_to_string(config_dir().join("timer.toml"))
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}
pub fn save_timer(t: &TimerFile) {
    if let Ok(s) = toml::to_string(t) {
        write_atomic("timer.toml", &s);
    }
}
pub fn next_id(a: &[Alarm]) -> u32 {
    a.iter().map(|x| x.id).max().unwrap_or(0) + 1
}

// ---------- время ----------
pub fn now_ms() -> i64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    d.as_millis() as i64
}
pub fn now_secs() -> i64 {
    now_ms() / 1000
}
pub fn local_tm(t: i64) -> libc::tm {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let tt = t as libc::time_t;
        libc::localtime_r(&tt, &mut tm);
        tm
    }
}
/// Понедельник = 0 … воскресенье = 6.
pub fn weekday(tm: &libc::tm) -> u8 {
    ((tm.tm_wday + 6) % 7) as u8
}

/// Город на вкладке «Часы»: смещение от UTC в минутах (Москва +180, Нью-Йорк −300).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldCity {
    pub name: &'static str,
    pub offset_min: i32,
}

const WORLD_CITIES: [WorldCity; 8] = [
    WorldCity { name: "Москва", offset_min: 180 },
    WorldCity { name: "Калининград", offset_min: 120 },
    WorldCity { name: "Екатеринбург", offset_min: 300 },
    WorldCity { name: "Новосибирск", offset_min: 420 },
    WorldCity { name: "Владивосток", offset_min: 600 },
    WorldCity { name: "Лондон", offset_min: 0 },
    WorldCity { name: "Нью-Йорк", offset_min: -300 },
    WorldCity { name: "Токио", offset_min: 540 },
];

pub fn world_cities() -> &'static [WorldCity] {
    &WORLD_CITIES
}

/// Час и минута в поясе `offset_min` от unix UTC. Без libc localtime: час по модулю 24, минута 0..=59.
/// Отрицательный офсет не уходит в минус.
pub fn world_hm(offset_min: i32, unix: i64) -> (u8, u8) {
    let day = 24 * 60 * 60;
    let shifted = unix.saturating_add(i64::from(offset_min).saturating_mul(60));
    let t = shifted.rem_euclid(day);
    let hour = (t / 3600) as u8;
    let minute = ((t % 3600) / 60) as u8;
    (hour, minute)
}

/// Ближайшее срабатывание строго после `now` (секунды эпохи) по местному времени.
/// Переход на летнее время: несуществующее время сдвигает mktime, повторяющееся берётся первое.
pub fn next_fire(a: &Alarm, now: i64) -> Option<i64> {
    let base = local_tm(now);
    for off in 0..=8 {
        let mut tm = base;
        tm.tm_mday += off;
        tm.tm_hour = a.hour as i32;
        tm.tm_min = a.minute as i32;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        let t = unsafe { libc::mktime(&mut tm) } as i64;
        if t <= now {
            continue;
        }
        let wd = weekday(&tm);
        if a.days == 0 || a.days >> wd & 1 == 1 {
            return Some(t);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Src {
    Alarm(u32),
    Snooze(u32),
    Timer,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ev {
    pub t: i64,
    pub src: Src,
}

/// Следующее срабатывание каждого источника строго после `after`.
fn upcoming(alarms: &[Alarm], snoozes: &[Snooze], timer: &TimerFile, after: i64) -> Vec<Ev> {
    let mut v = Vec::new();
    for a in alarms.iter().filter(|a| a.enabled) {
        if let Some(t) = next_fire(a, after) {
            v.push(Ev { t, src: Src::Alarm(a.id) });
        }
    }
    for s in snoozes {
        if s.at > after {
            v.push(Ev { t: s.at, src: Src::Snooze(s.id) });
        }
    }
    if timer.end_ms > 0 {
        let t = (timer.end_ms + 999) / 1000;
        if t > after {
            v.push(Ev { t, src: Src::Timer });
        }
    }
    v
}

/// Самое раннее событие строго после `after`.
pub fn next_event(alarms: &[Alarm], snoozes: &[Snooze], timer: &TimerFile, after: i64) -> Option<Ev> {
    upcoming(alarms, snoozes, timer, after).into_iter().min_by_key(|e| e.t)
}

/// Продвигает «последнюю проверку» до `now`; возвращает сработавшие события.
/// События старше `grace` секунд (спали/были выключены) пропускаются.
/// В одну секунду отдаются все источники: иначе `last = t` прячет второй будильник,
/// отложку и таймер (`next_fire` ищет строго после). Однократный (days == 0) здесь не гасится.
pub fn advance(alarms: &[Alarm], snoozes: &[Snooze], timer: &TimerFile, last: i64, now: i64, grace: i64) -> (Vec<Ev>, i64) {
    let mut last = last.min(now);
    let mut due = Vec::new();
    loop {
        let batch = upcoming(alarms, snoozes, timer, last);
        let Some(t) = batch.iter().map(|e| e.t).min() else { break };
        if t > now {
            break;
        }
        for ev in batch.into_iter().filter(|e| e.t == t) {
            if now - ev.t <= grace {
                due.push(ev);
            }
        }
        last = t;
    }
    (due, now)
}

// ---------- форматирование ----------
pub fn days_summary(days: u8) -> String {
    match days {
        0x7f => "Каждый день".into(),
        0x1f => "По будням".into(),
        0x60 => "По выходным".into(),
        _ => (0..7).filter(|i| days >> i & 1 == 1).map(|i| DAYS_RU[i]).collect::<Vec<_>>().join(", "),
    }
}
pub fn fmt_delta(secs: i64) -> String {
    let m = (secs.max(0) + 59) / 60;
    if m < 60 {
        format!("{m} мин")
    } else if m < 24 * 60 {
        format!("{} ч {} мин", m / 60, m % 60)
    } else {
        format!("{} д {} ч", m / 1440, m % 1440 / 60)
    }
}
pub const MONTHS_GEN: [&str; 12] =
    ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
pub const WEEKDAYS_FULL: [&str; 7] = ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье"];

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    extern "C" {
        fn tzset();
    }
    static TZLOCK: Mutex<()> = Mutex::new(());
    fn with_tz<R>(tz: &str, f: impl FnOnce() -> R) -> R {
        let _g = TZLOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("TZ", tz);
        unsafe { tzset() };
        f()
    }
    fn ts(tz_h: i64, y: i32, mo: i32, d: i32, h: i32, mi: i32) -> i64 {
        // эпоха для местного времени с фиксированным смещением (без DST)
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_year = y - 1900;
        tm.tm_mon = mo - 1;
        tm.tm_mday = d;
        tm.tm_hour = h;
        tm.tm_min = mi;
        let utc = unsafe { libc::timegm(&mut tm) } as i64;
        utc - tz_h * 3600
    }
    const BISHKEK: &str = "<+06>-6";

    #[test]
    fn once_today_or_tomorrow() {
        with_tz(BISHKEK, || {
            let a = Alarm::new(1, 7, 30);
            // 25.10.2026 — воскресенье; сейчас 07:00 → сегодня 07:30
            assert_eq!(next_fire(&a, ts(6, 2026, 10, 25, 7, 0)), Some(ts(6, 2026, 10, 25, 7, 30)));
            // ровно 07:30:00 → уже завтра (строго после)
            assert_eq!(next_fire(&a, ts(6, 2026, 10, 25, 7, 30)), Some(ts(6, 2026, 10, 26, 7, 30)));
        });
    }
    #[test]
    fn weekdays_skip_weekend() {
        with_tz(BISHKEK, || {
            let mut a = Alarm::new(1, 8, 0);
            a.days = 0x1f; // Пн-Пт
            // пятница 23.10.2026 09:00 → понедельник 26.10 08:00
            assert_eq!(next_fire(&a, ts(6, 2026, 10, 23, 9, 0)), Some(ts(6, 2026, 10, 26, 8, 0)));
            // воскресенье 25.10 → понедельник
            assert_eq!(next_fire(&a, ts(6, 2026, 10, 25, 12, 0)), Some(ts(6, 2026, 10, 26, 8, 0)));
        });
    }
    #[test]
    fn single_weekday_a_week_ahead() {
        with_tz(BISHKEK, || {
            let mut a = Alarm::new(1, 8, 0);
            a.days = 1 << 6; // воскресенье
            // воскресенье 25.10 08:00:01 → следующее воскресенье 01.11
            assert_eq!(next_fire(&a, ts(6, 2026, 10, 25, 8, 0) + 1), Some(ts(6, 2026, 11, 1, 8, 0)));
        });
    }
    #[test]
    fn midnight_rollover() {
        with_tz(BISHKEK, || {
            let a = Alarm::new(1, 0, 5);
            // 23:59 пятницы → 00:05 субботы
            assert_eq!(next_fire(&a, ts(6, 2026, 10, 23, 23, 59)), Some(ts(6, 2026, 10, 24, 0, 5)));
            // конец месяца/года
            assert_eq!(next_fire(&a, ts(6, 2026, 12, 31, 23, 59)), Some(ts(6, 2027, 1, 1, 0, 5)));
        });
    }
    #[test]
    fn dst_spring_forward_and_fall_back() {
        with_tz("EST5EDT,M3.2.0,M11.1.0", || {
            // 8 марта 2026 в 02:00 → 03:00; будильник 07:00 каждый день
            let a = Alarm::new(1, 7, 0);
            let before = ts(-5, 2026, 3, 7, 12, 0);
            let t = next_fire(&a, before).unwrap();
            assert_eq!(t, ts(-5, 2026, 3, 8, 7, 0) - 3600); // 07:00 EDT = 11:00 UTC
            // будильник 07:00 в день смены: на 1 час раньше по «звёздному» интервалу, но всё равно 07:00 местного
            let tm = local_tm(t);
            assert_eq!((tm.tm_hour, tm.tm_min), (7, 0));
            // осень, 1 ноября 2026: 07:00 EST
            let t2 = next_fire(&a, ts(-5, 2026, 10, 31, 3, 0)).unwrap();
            let tm2 = local_tm(t2);
            assert_eq!((tm2.tm_mday, tm2.tm_hour), (31, 7));
            let t3 = next_fire(&a, t2).unwrap();
            let tm3 = local_tm(t3);
            assert_eq!((tm3.tm_mon, tm3.tm_mday, tm3.tm_hour, tm3.tm_min), (10, 1, 7, 0));
            assert_eq!(t3 - t2, 25 * 3600); // сутки удлинились на час
        });
    }
    #[test]
    fn clock_change_backwards_and_forwards() {
        with_tz(BISHKEK, || {
            let a = Alarm::new(1, 7, 30);
            let al = [a.clone()];
            let tm = TimerFile::default();
            let t0 = ts(6, 2026, 10, 25, 7, 29);
            // обычный ход: 07:29:00 → 07:30:05, сработало
            let (due, last) = advance(&al, &[], &tm, t0, ts(6, 2026, 10, 25, 7, 30) + 5, 120);
            assert_eq!(due, vec![Ev { t: ts(6, 2026, 10, 25, 7, 30), src: Src::Alarm(1) }]);
            // повторно то же время не срабатывает
            let (due2, _) = advance(&al, &[], &tm, last, last + 10, 120);
            assert!(due2.is_empty());
            // время переведено назад на час (после 07:30): будильник снова сработает в 07:30
            let back = ts(6, 2026, 10, 25, 6, 40);
            let (d3, l3) = advance(&al, &[], &tm, last, back, 120);
            assert!(d3.is_empty() && l3 == back);
            let (d4, _) = advance(&al, &[], &tm, l3, ts(6, 2026, 10, 25, 7, 30) + 1, 120);
            assert_eq!(d4.len(), 1);
            // время переведено вперёд за будильник на час — пропущенный не звонит (старше grace)
            let (d5, _) = advance(&al, &[], &tm, back, ts(6, 2026, 10, 25, 8, 40), 120);
            assert!(d5.is_empty());
            // но проснувшись из сна через 30 с после — звонит
            let (d6, _) = advance(&al, &[], &tm, back, ts(6, 2026, 10, 25, 7, 30) + 30, 120);
            assert_eq!(d6.len(), 1);
        });
    }
    #[test]
    fn disabled_snooze_timer() {
        with_tz(BISHKEK, || {
            let mut a = Alarm::new(1, 7, 30);
            a.enabled = false;
            let now = ts(6, 2026, 10, 25, 7, 0);
            let sn = [Snooze { id: 1, at: now + 600 }];
            let tf = TimerFile { total: 60, end_ms: (now + 300) * 1000 + 400, left_ms: 0 };
            let e = next_event(&[a.clone()], &sn, &tf, now).unwrap();
            assert_eq!(e, Ev { t: now + 301, src: Src::Timer });
            let (due, _) = advance(&[a], &sn, &tf, now, now + 700, 1000);
            assert_eq!(due.len(), 2);
            assert_eq!(due[1].src, Src::Snooze(1));
        });
    }
    #[test]
    fn toml_roundtrip() {
        let mut a = Alarm::new(3, 6, 5);
        a.days = 0b0100101;
        a.label = "Зарядка".into();
        let t = toml::to_string(&AlarmFile { alarms: vec![a.clone()] }).unwrap();
        assert!(t.contains("\"mon\"") && t.contains("\"sun\"") == false);
        let back: AlarmFile = toml::from_str(&t).unwrap();
        assert_eq!(back.alarms[0], a);
    }
    #[test]
    fn summaries() {
        assert_eq!(days_summary(0x7f), "Каждый день");
        assert_eq!(days_summary(0b101), "Пн, Ср");
        assert_eq!(fmt_delta(7 * 3600 + 12 * 60), "7 ч 12 мин");
    }
    #[test]
    fn days_still_mon_to_sun_and_vibrate_defaults() {
        let fresh = Alarm::new(1, 8, 0);
        assert!(fresh.vibrate);
        let mut all = fresh.clone();
        all.days = 0x7f;
        let t = toml::to_string(&AlarmFile { alarms: vec![all] }).unwrap();
        for k in ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] {
            assert!(t.contains(&format!("\"{k}\"")), "{t}");
        }
        // поле можно не писать — serde default true, время на месте
        let raw = "[[alarm]]\nid = 4\nhour = 6\nminute = 5\n";
        let back: AlarmFile = toml::from_str(raw).unwrap();
        assert!(back.alarms[0].vibrate);
        assert_eq!((back.alarms[0].hour, back.alarms[0].minute), (6, 5));
    }
    #[test]
    fn world_hm_known_unix() {
        // 1_700_000_000 = 2023-11-14 22:13:20 UTC
        assert_eq!(world_hm(0, 1_700_000_000), (22, 13));
        assert_eq!(world_hm(180, 1_700_000_000), (1, 13));
        let (h, m) = world_hm(-300, 1_700_000_000);
        assert_eq!((h, m), (17, 13));
        assert!(h < 24 && m < 60);
        // далеко в минус — всё равно 0..=23 и 0..=59
        let (h2, m2) = world_hm(-20 * 60, 30);
        assert!(h2 < 24 && m2 < 60);
        let cities = world_cities();
        assert_eq!(cities[0], WorldCity { name: "Москва", offset_min: 180 });
        assert_eq!(cities.iter().find(|c| c.name == "Нью-Йорк").unwrap().offset_min, -300);
        assert_eq!(cities.len(), 8);
    }
    #[test]
    fn same_second_keeps_every_source() {
        with_tz(BISHKEK, || {
            let a1 = Alarm::new(1, 7, 30);
            let a2 = Alarm::new(2, 7, 30);
            let now = ts(6, 2026, 10, 25, 7, 0);
            let fire = ts(6, 2026, 10, 25, 7, 30);
            let sn = [Snooze { id: 9, at: fire }];
            let tf = TimerFile { total: 30, end_ms: fire * 1000, left_ms: 0 };
            let (due, _) = advance(&[a1.clone(), a2.clone()], &sn, &tf, now, fire + 5, 120);
            assert_eq!(
                due,
                vec![
                    Ev { t: fire, src: Src::Alarm(1) },
                    Ev { t: fire, src: Src::Alarm(2) },
                    Ev { t: fire, src: Src::Snooze(9) },
                    Ev { t: fire, src: Src::Timer },
                ]
            );
            // однократный гасит демон после звонка, не advance
            assert!(a1.enabled && a1.days == 0);
            let (again, _) = advance(&[a1, a2], &sn, &tf, fire + 5, fire + 15, 120);
            assert!(again.is_empty());
        });
    }
    #[test]
    fn daily_repeats_across_grace_window() {
        with_tz(BISHKEK, || {
            let mut a = Alarm::new(1, 8, 0);
            a.days = 0x7f;
            let t1 = ts(6, 2026, 10, 25, 8, 0);
            let t2 = ts(6, 2026, 10, 26, 8, 0);
            let (due, _) = advance(&[a], &[], &TimerFile::default(), t1 - 10, t2 + 5, 48 * 3600);
            assert_eq!(due.iter().map(|e| e.t).collect::<Vec<_>>(), vec![t1, t2]);
        });
    }

    #[test]
    fn alarm_due_during_boot_rings_once() {
        with_tz(BISHKEK, || {
            let mut a = Alarm::new(1, 7, 0);
            a.days = 0b1111111;
            let t = next_fire(&a, ts(6, 2026, 10, 25, 3, 0)).unwrap();
            let tf = TimerFile::default();
            let last = crate::daemon::start_last(Some(t - 3000), t + 60, 120);
            let (due, nl) = advance(&[a.clone()], &[], &tf, last, t + 60, 120);
            assert_eq!(due.len(), 1);
            let (due2, _) = advance(&[a], &[], &tf, nl, t + 61, 120);
            assert!(due2.is_empty());
        });
    }

    #[test]
    fn timezone_change_moves_next_fire() {
        let a = Alarm::new(1, 7, 0);
        let now = ts(6, 2026, 10, 25, 3, 0); // 21:00 UTC 24-го
        let bishkek = with_tz(BISHKEK, || next_fire(&a, now).unwrap());
        assert_eq!(bishkek, ts(6, 2026, 10, 25, 7, 0));
        // тот же момент, но телефон переехал в Москву (+3): 07:00 наступит на 3 часа позже
        let moscow = with_tz("<+03>-3", || next_fire(&a, now).unwrap());
        assert_eq!(moscow, ts(3, 2026, 10, 25, 7, 0));
        assert_eq!(moscow - bishkek, 3 * 3600);
    }

    #[test]
    fn snooze_and_multiple_alarms_same_minute() {
        with_tz(BISHKEK, || {
            let a = Alarm::new(1, 7, 0);
            let b = Alarm::new(2, 7, 0);
            let t = ts(6, 2026, 10, 25, 7, 0);
            let sn = [Snooze { id: 1, at: t + 600 }];
            let tf = TimerFile::default();
            let (due, nl) = advance(&[a.clone(), b.clone()], &sn, &tf, t - 5, t + 2, 120);
            assert_eq!(due.len(), 2);
            let (d2, _) = advance(&[a, b], &sn, &tf, nl, t + 601, 120);
            assert_eq!(d2, vec![Ev { t: t + 600, src: Src::Snooze(1) }]);
        });
    }
}
