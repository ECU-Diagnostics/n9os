//! Предупреждения о батарее. Машина чистая (без часов и без D-Bus).
//! Поток `spawn` спит на системной шине: PropertiesChanged DisplayDevice и
//! NameOwnerChanged UPower. Notify — на сессионной шине. Таймера нет.
//! Нет UPower — sysfs не опрашивается, поток ждёт появления службы.
//! Время, мощность и температура только дополняют текст и защёлку перегрева.
//! Тики TimeToEmpty/TimeToFull сами по себе машину не будят.

use crate::dbusutil::PROPS;
use crate::status::BatteryStatus;
use std::collections::HashMap;
use zbus::blocking::{fdo::DBusProxy, Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::{MatchRule, Message};

/// Ниже или равно на разряде — «Батарея разряжается».
pub const THRESHOLD_LOW: u8 = 15;
/// Ниже или равно на разряде — «Батарея почти разряжена».
pub const THRESHOLD_CRITICAL: u8 = 5;
/// Перевооружение, когда процент строго выше этого (либо началась зарядка / full).
pub const THRESHOLD_REARM: u8 = 20;

pub const APP_NAME: &str = "Батарея";
pub const APP_ICON: &str = "battery";
/// Подсказка category. Не категория звонка.
pub const HINT_CATEGORY: &str = "device";

pub const EXPIRE_STICKY_MS: i32 = 0;
pub const EXPIRE_CHARGING_MS: i32 = 8000;

/// Зарядка медленная, если мощность известна и строго меньше этого (Вт).
const SLOW_CHARGE_W: f64 = 2.5;
/// Перегрев. Снятие защёлки — известная температура строго ниже `OVERHEAT_CLEAR_C`.
const OVERHEAT_C: f64 = 45.0;
const OVERHEAT_CLEAR_C: f64 = 40.0;

const SUMMARY_LOW: &str = "Батарея разряжается";
const SUMMARY_CRITICAL: &str = "Батарея почти разряжена";
const SUMMARY_CHARGING: &str = "Зарядка";
const SUMMARY_FULL: &str = "Батарея заряжена";
const SUMMARY_OVERHEAT: &str = "Батарея перегрета";

const NO_ACTIONS: &[&str] = &[];
const OPEN_ACTIONS: &[&str] = &["default", "Открыть"];

const NOTIFY_DEST: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_IFACE: &str = "org.freedesktop.Notifications";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    Low,
    Critical,
    Charging,
    Full,
    Overheat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub kind: AlertKind,
    pub summary: &'static str,
    pub body: String,
    pub urgency: u8,
    pub expire_ms: i32,
    /// Hint `sound-name`.
    pub sound_name: &'static str,
    /// Hint `x-n9-vibrate`. У «Батарея заряжена» — false.
    pub vibrate: bool,
    /// Пары ключ/подпись. Пусто, кроме Critical и Overheat.
    pub actions: &'static [&'static str],
}

impl Alert {
    fn pack(kind: AlertKind, summary: &'static str, body: String, urgency: u8, expire_ms: i32) -> Self {
        let (sound_name, vibrate, actions) = match kind {
            AlertKind::Low => ("dialog-warning", true, NO_ACTIONS),
            AlertKind::Critical => ("alarm-clock-elapsed", true, OPEN_ACTIONS),
            AlertKind::Charging => ("power-plug", true, NO_ACTIONS),
            AlertKind::Full => ("complete", false, NO_ACTIONS),
            AlertKind::Overheat => ("alarm-clock-elapsed", true, OPEN_ACTIONS),
        };
        Self { kind, summary, body, urgency, expire_ms, sound_name, vibrate, actions }
    }
    fn low(p: u8, time_to_empty: i64) -> Self {
        Self::pack(AlertKind::Low, SUMMARY_LOW, remain_body(format!("Осталось {p}%"), time_to_empty), 1, EXPIRE_STICKY_MS)
    }
    fn critical(p: u8, time_to_empty: i64) -> Self {
        Self::pack(
            AlertKind::Critical,
            SUMMARY_CRITICAL,
            remain_body(format!("Осталось {p}%. Подключите зарядку."), time_to_empty),
            2,
            EXPIRE_STICKY_MS,
        )
    }
    fn charging(p: u8, time_to_full: i64, slow: bool) -> Self {
        let mut body = format!("Батарея заряжается, {p}%");
        if let Some(h) = human_duration(time_to_full) {
            body.push_str(" До полной примерно ");
            body.push_str(&h);
            body.push('.');
        }
        if slow {
            body.push_str(" Медленная зарядка.");
        }
        Self::pack(AlertKind::Charging, SUMMARY_CHARGING, body, 0, EXPIRE_CHARGING_MS)
    }
    fn full() -> Self {
        Self::pack(AlertKind::Full, SUMMARY_FULL, "Можно отключить зарядку.".into(), 0, EXPIRE_CHARGING_MS)
    }
    fn overheat(temp_c: f64) -> Self {
        let degrees = temp_c.floor() as i64;
        Self::pack(
            AlertKind::Overheat,
            SUMMARY_OVERHEAT,
            format!("Температура {degrees}°. Отключите зарядку и дайте остыть."),
            2,
            EXPIRE_STICKY_MS,
        )
    }
}

fn remain_body(mut body: String, secs: i64) -> String {
    if let Some(h) = human_duration(secs) {
        body.push_str(" Хватит примерно на ");
        body.push_str(&h);
        body.push('.');
    }
    body
}

/// 0 и меньше — неизвестно. Секунды в текст не входят: меньше минуты, «N мин», «H ч» или «H ч M мин».
pub fn human_duration(secs: i64) -> Option<String> {
    if secs <= 0 {
        return None;
    }
    if secs < 60 {
        return Some("меньше минуты".to_string());
    }
    let total_min = secs / 60;
    let hours = total_min / 60;
    let mins = total_min % 60;
    Some(if hours == 0 {
        format!("{mins} мин")
    } else if mins == 0 {
        format!("{hours} ч")
    } else {
        format!("{hours} ч {mins} мин")
    })
}

/// Зарядка и известная мощность строго между 0 и 2.5 Вт. Ноль — неизвестно, не медленная.
fn slow_charge(charging: bool, watts: f64) -> bool {
    charging && watts.is_finite() && watts > 0.0 && watts < SLOW_CHARGE_W
}

/// 0, отрицательное и нечисло — неизвестная температура.
fn known_temp(t: f64) -> Option<f64> {
    (t.is_finite() && t > 0.0).then_some(t)
}

/// Состояние машины предупреждений. Снаружи его двигает только `decide`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    seen: bool,
    charging: bool,
    full: bool,
    low_armed: bool,
    crit_armed: bool,
    full_said: bool,
    /// «Зарядка» уже сказана в этой сессии подключения. Старт на зарядке — нет.
    charging_said: bool,
    /// Фраза «Медленная зарядка» уже ушла (в первом тосте или одним обновлением).
    slow_said: bool,
    overheat_armed: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            seen: false,
            charging: false,
            full: false,
            low_armed: true,
            crit_armed: true,
            full_said: false,
            charging_said: false,
            slow_said: false,
            overheat_armed: true,
        }
    }
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Публичный шаг машины. `percent` вне 0..=100 зажимается в диапазон.
/// Время, мощность и температура — нули: старые тексты без дописок.
pub fn decide(state: &mut State, present: bool, percent: u8, charging: bool, full: bool) -> Vec<Alert> {
    step(state, present, percent, charging, full)
}

/// То же, что `decide`. Для юнит-тестов внутри крейта.
pub(crate) fn step(state: &mut State, present: bool, percent: u8, charging: bool, full: bool) -> Vec<Alert> {
    step_ext(state, present, percent, charging, full, 0, 0, 0.0, 0.0)
}

/// Полный шаг. `time_to_*` в секундах, `energy_rate_w` в ваттах, `temperature_c` в °C.
/// Ноль у каждого из них — неизвестно.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step_ext(
    state: &mut State,
    present: bool,
    percent: u8,
    charging: bool,
    full: bool,
    time_to_empty: i64,
    time_to_full: i64,
    energy_rate_w: f64,
    temperature_c: f64,
) -> Vec<Alert> {
    if !present {
        *state = State::default();
        return Vec::new();
    }
    let percent = percent.min(100);
    let slow = slow_charge(charging, energy_rate_w);
    let mut out = Vec::new();
    if !state.seen {
        // Уже полная на старте демона: не повторять, пока заряд не отключат.
        if full {
            state.full_said = true;
        }
    } else if !state.charging && charging {
        out.push(Alert::charging(percent, time_to_full, slow));
        state.charging_said = true;
        if slow {
            state.slow_said = true;
        }
    } else if charging && state.charging_said && slow && !state.slow_said {
        // Мощность пришла следом: одно обновление того же «Зарядка», потом тишина.
        out.push(Alert::charging(percent, time_to_full, true));
        state.slow_said = true;
    }
    if state.seen && !state.full && full && !state.full_said {
        out.push(Alert::full());
        state.full_said = true;
    }
    // «Пока не отключили заряд»: и зарядка, и full держат одно срабатывание.
    if !charging && !full {
        state.full_said = false;
    }
    if !charging {
        state.charging_said = false;
        state.slow_said = false;
    }
    // Защёлка процента снимается выше 20, при начале зарядки и на full.
    if charging || full || percent > THRESHOLD_REARM {
        state.low_armed = true;
        state.crit_armed = true;
    }
    let discharging = !charging && !full;
    if discharging && percent <= THRESHOLD_LOW && state.low_armed {
        out.push(Alert::low(percent, time_to_empty));
        state.low_armed = false;
    }
    if discharging && percent <= THRESHOLD_CRITICAL && state.crit_armed {
        out.push(Alert::critical(percent, time_to_empty));
        state.crit_armed = false;
    }
    if let Some(t) = known_temp(temperature_c) {
        if t >= OVERHEAT_C && state.overheat_armed {
            out.push(Alert::overheat(t));
            state.overheat_armed = false;
        } else if t < OVERHEAT_CLEAR_C {
            state.overheat_armed = true;
        }
    }
    state.seen = true;
    state.charging = charging;
    state.full = full;
    out
}

/// Снимок для машины. Запасной sysfs внутри `upower::read` — это «батареи нет».
pub(crate) fn observation(st: &BatteryStatus) -> (bool, u8, bool, bool) {
    if st.source != "upower" || !st.present || !st.percent.is_finite() || st.percent < 0.0 {
        return (false, 0, false, false);
    }
    let percent = st.percent.round().clamp(0.0, 100.0) as u8;
    (true, percent, st.charging, st.full)
}

/// Поток предупреждений. Соединения забирает себе; вызывающий клонирует шину, если она ещё нужна.
pub fn spawn(system: zbus::blocking::Connection, session: zbus::blocking::Connection) {
    std::thread::Builder::new().name("n9-sys-battery".into()).spawn(move || run(system, session)).ok();
}

fn run(system: Connection, session: Connection) {
    let incoming = subscribe(&system);
    let mut state = State::new();
    let mut replaces = 0u32;
    // Уже есть служба — одна выборка. Иначе спим в итераторе, sysfs не трогаем.
    if upower_owned(&system) {
        apply(&system, &session, &mut state, &mut replaces, true);
    }
    for msg in incoming {
        // Ошибка чтения сокета не должна стать горячим циклом: шина умерла — поток тоже.
        let msg = match msg {
            Ok(m) => m,
            Err(e) => {
                eprintln!("n9-sys: батарея: шина: {e}");
                break;
            }
        };
        if let Some(owned) = upower_owner(&msg) {
            apply(&system, &session, &mut state, &mut replaces, owned);
        } else if display_props(&msg) {
            apply(&system, &session, &mut state, &mut replaces, true);
        }
    }
}

fn apply(system: &Connection, session: &Connection, state: &mut State, replaces: &mut u32, owned: bool) {
    let alerts = if owned {
        let st = crate::upower::read(Some(system));
        let (present, percent, charging, full) = observation(&st);
        step_ext(
            state,
            present,
            percent,
            charging,
            full,
            st.time_to_empty,
            st.time_to_full,
            st.energy_rate_w,
            st.temperature_c,
        )
    } else {
        decide(state, false, 0, false, false)
    };
    for alert in alerts {
        notify(session, replaces, &alert);
    }
}

fn notify(session: &Connection, replaces: &mut u32, alert: &Alert) {
    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    hints.insert("urgency", Value::U8(alert.urgency));
    hints.insert("category", Value::from(HINT_CATEGORY));
    hints.insert("sound-name", Value::from(alert.sound_name));
    hints.insert("x-n9-vibrate", Value::Bool(alert.vibrate));
    let actions: Vec<&str> = alert.actions.to_vec();
    match session.call_method(
        Some(NOTIFY_DEST),
        NOTIFY_PATH,
        Some(NOTIFY_IFACE),
        "Notify",
        &(APP_NAME, *replaces, APP_ICON, alert.summary, alert.body.as_str(), actions, hints, alert.expire_ms),
    ) {
        Ok(msg) => match msg.body().deserialize::<u32>() {
            Ok(id) => *replaces = id,
            Err(e) => eprintln!("n9-sys: батарея: Notify id: {e}"),
        },
        Err(e) => eprintln!("n9-sys: батарея: Notify: {e}"),
    }
}

fn upower_owned(conn: &Connection) -> bool {
    match conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &(crate::upower::DEST,),
    ) {
        Ok(msg) => msg.body().deserialize::<bool>().unwrap_or(false),
        Err(_) => false,
    }
}

/// `Some(true)` — UPower появился, `Some(false)` — исчез. Чужие имена — `None`.
fn upower_owner(msg: &Message) -> Option<bool> {
    let h = msg.header();
    if h.message_type() != Type::Signal {
        return None;
    }
    if h.interface().map(|i| i.as_str()) != Some("org.freedesktop.DBus") {
        return None;
    }
    if h.member().map(|m| m.as_str()) != Some("NameOwnerChanged") {
        return None;
    }
    let (name, _old, new) = msg.body().deserialize::<(String, String, String)>().ok()?;
    (name == crate::upower::DEST).then_some(!new.is_empty())
}

fn display_props(msg: &Message) -> bool {
    let h = msg.header();
    if h.message_type() != Type::Signal
        || h.interface().map(|i| i.as_str()) != Some(PROPS)
        || h.member().map(|m| m.as_str()) != Some("PropertiesChanged")
        || h.path().map(|p| p.as_str()) != Some(crate::upower::DISPLAY)
    {
        return false;
    }
    // TimeToEmpty/TimeToFull тикают сами. Temperature и EnergyRate будят перегрев и медленную зарядку.
    match msg.body().deserialize::<(String, crate::dbusutil::Props, Vec<String>)>() {
        Ok((_, changed, invalid)) => {
            changed.keys().any(|k| display_prop_matters(k.as_str()))
                || invalid.iter().any(|k| display_prop_matters(k.as_str()))
        }
        Err(_) => true,
    }
}

fn display_prop_matters(k: &str) -> bool {
    matches!(k, "Percentage" | "State" | "IsPresent" | "Temperature" | "EnergyRate")
}

fn subscribe(conn: &Connection) -> MessageIterator {
    let mut rules = Vec::new();
    if let Ok(b) = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(crate::upower::DEST)
        .and_then(|b| b.interface(PROPS))
        .and_then(|b| b.member("PropertiesChanged"))
        .and_then(|b| b.path(crate::upower::DISPLAY))
    {
        rules.push(b.build());
    }
    if let Ok(b) = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")
        .and_then(|b| b.interface("org.freedesktop.DBus"))
        .and_then(|b| b.member("NameOwnerChanged"))
        .and_then(|b| b.add_arg(crate::upower::DEST))
    {
        rules.push(b.build());
    }
    if let Ok(proxy) = DBusProxy::new(conn) {
        for rule in rules {
            let _ = proxy.add_match_rule(rule);
        }
    }
    MessageIterator::from(conn.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(alerts: &[Alert]) -> Vec<AlertKind> {
        alerts.iter().map(|a| a.kind).collect()
    }

    #[test]
    fn boot_discharging_10_is_low() {
        let mut s = State::new();
        let a = step(&mut s, true, 10, false, false);
        assert_eq!(kinds(&a), vec![AlertKind::Low]);
        assert_eq!(a[0].summary, "Батарея разряжается");
        assert_eq!(a[0].body, "Осталось 10%");
        assert_eq!(a[0].urgency, 1);
        assert_eq!(a[0].expire_ms, 0);
        assert!(step(&mut s, true, 10, false, false).is_empty());
    }

    #[test]
    fn boot_discharging_4_is_low_and_critical() {
        let mut s = State::new();
        let a = decide(&mut s, true, 4, false, false);
        assert_eq!(kinds(&a), vec![AlertKind::Low, AlertKind::Critical]);
        assert_eq!(a[1].summary, "Батарея почти разряжена");
        assert_eq!(a[1].body, "Осталось 4%. Подключите зарядку.");
        assert_eq!(a[1].urgency, 2);
        assert_eq!(a[1].expire_ms, 0);
    }

    #[test]
    fn boot_charging_silent_then_14_low() {
        let mut s = State::new();
        assert!(decide(&mut s, true, 50, true, false).is_empty());
        let a = decide(&mut s, true, 14, false, false);
        assert_eq!(kinds(&a), vec![AlertKind::Low]);
        assert_eq!(a[0].body, "Осталось 14%");
    }

    #[test]
    fn charge_after_low_rearms() {
        let mut s = State::new();
        assert_eq!(kinds(&decide(&mut s, true, 12, false, false)), vec![AlertKind::Low]);
        assert!(decide(&mut s, true, 12, false, false).is_empty());
        let a = decide(&mut s, true, 12, true, false);
        assert_eq!(kinds(&a), vec![AlertKind::Charging]);
        assert_eq!(a[0].summary, "Зарядка");
        assert_eq!(a[0].body, "Батарея заряжается, 12%");
        assert_eq!(a[0].urgency, 0);
        assert_eq!(a[0].expire_ms, 8000);
        assert!(decide(&mut s, true, 13, true, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 12, false, false)), vec![AlertKind::Low]);
    }

    #[test]
    fn full_after_charging_once() {
        let mut s = State::new();
        assert!(decide(&mut s, true, 40, true, false).is_empty());
        let a = decide(&mut s, true, 100, false, true);
        assert_eq!(kinds(&a), vec![AlertKind::Full]);
        assert_eq!(a[0].summary, "Батарея заряжена");
        assert_eq!(a[0].body, "Можно отключить зарядку.");
        assert_eq!(a[0].urgency, 0);
        assert_eq!(a[0].expire_ms, 8000);
        assert!(decide(&mut s, true, 100, false, true).is_empty());
    }

    #[test]
    fn boot_full_stays_silent_until_unplugged() {
        let mut s = State::new();
        assert!(decide(&mut s, true, 100, false, true).is_empty());
        assert!(decide(&mut s, true, 100, false, true).is_empty());
        assert!(decide(&mut s, true, 90, false, false).is_empty());
        let a = decide(&mut s, true, 95, true, false);
        assert_eq!(kinds(&a), vec![AlertKind::Charging]);
        assert_eq!(kinds(&decide(&mut s, true, 100, false, true)), vec![AlertKind::Full]);
    }

    #[test]
    fn hysteresis_20_does_not_rearm_21_does() {
        let mut s = State::new();
        assert!(decide(&mut s, true, 40, false, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 15, false, false)), vec![AlertKind::Low]);
        assert!(decide(&mut s, true, 10, false, false).is_empty());
        assert!(decide(&mut s, true, 20, false, false).is_empty());
        assert!(decide(&mut s, true, 14, false, false).is_empty());
        assert!(decide(&mut s, true, 21, false, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 14, false, false)), vec![AlertKind::Low]);
    }

    #[test]
    fn critical_once_then_only_on_rearm() {
        let mut s = State::new();
        assert_eq!(kinds(&decide(&mut s, true, 10, false, false)), vec![AlertKind::Low]);
        assert_eq!(kinds(&decide(&mut s, true, 4, false, false)), vec![AlertKind::Critical]);
        assert!(decide(&mut s, true, 3, false, false).is_empty());
        assert!(decide(&mut s, true, 16, false, false).is_empty());
        assert!(decide(&mut s, true, 4, false, false).is_empty());
        assert!(decide(&mut s, true, 21, false, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 4, false, false)), vec![AlertKind::Low, AlertKind::Critical]);
    }

    #[test]
    fn boot_on_charger_at_4_is_silent_until_unplug() {
        let mut s = State::new();
        assert!(decide(&mut s, true, 4, true, false).is_empty());
        assert!(decide(&mut s, true, 4, true, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 4, false, false)), vec![AlertKind::Low, AlertKind::Critical]);
    }

    #[test]
    fn absent_resets_to_first_sample() {
        let mut s = State::new();
        assert_eq!(kinds(&decide(&mut s, true, 8, false, false)), vec![AlertKind::Low]);
        assert!(decide(&mut s, false, 8, false, false).is_empty());
        assert!(decide(&mut s, true, 50, true, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 9, false, false)), vec![AlertKind::Low]);
    }

    #[test]
    fn full_not_repeated_while_still_plugged() {
        let mut s = State::new();
        assert!(decide(&mut s, true, 90, true, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 100, false, true)), vec![AlertKind::Full]);
        assert_eq!(kinds(&decide(&mut s, true, 99, true, false)), vec![AlertKind::Charging]);
        assert!(decide(&mut s, true, 100, false, true).is_empty());
    }

    #[test]
    fn sysfs_and_bad_percent_are_absent() {
        let sysfs = BatteryStatus {
            present: true,
            percent: 4.0,
            charging: false,
            full: false,
            source: "sysfs",
            ..Default::default()
        };
        let (present, percent, charging, full) = observation(&sysfs);
        let mut s = State::new();
        assert!(decide(&mut s, present, percent, charging, full).is_empty());
        let up = BatteryStatus { present: true, percent: 4.4, charging: false, source: "upower", ..Default::default() };
        let (present, percent, charging, full) = observation(&up);
        assert_eq!((present, percent, charging, full), (true, 4, false, false));
        assert_eq!(kinds(&decide(&mut s, present, percent, charging, full)), vec![AlertKind::Low, AlertKind::Critical]);

        let weird = BatteryStatus { present: true, percent: -1.0, source: "upower", ..Default::default() };
        assert_eq!(observation(&weird).0, false);
        let high = BatteryStatus { present: true, percent: 15.6, charging: false, source: "upower", ..Default::default() };
        assert_eq!(observation(&high).1, 16);
    }

    #[test]
    fn category_is_device() {
        assert_eq!(HINT_CATEGORY, "device");
        assert!(!HINT_CATEGORY.contains("call"));
        assert_eq!(APP_NAME, "Батарея");
        assert_eq!(APP_ICON, "battery");
        assert_eq!((THRESHOLD_LOW, THRESHOLD_CRITICAL, THRESHOLD_REARM), (15, 5, 20));
    }

    fn ext(
        state: &mut State,
        percent: u8,
        charging: bool,
        full: bool,
        time_to_empty: i64,
        time_to_full: i64,
        watts: f64,
        temp_c: f64,
    ) -> Vec<Alert> {
        step_ext(state, true, percent, charging, full, time_to_empty, time_to_full, watts, temp_c)
    }

    #[test]
    fn human_duration_buckets() {
        assert_eq!(human_duration(0), None);
        assert_eq!(human_duration(-5), None);
        assert_eq!(human_duration(30).as_deref(), Some("меньше минуты"));
        assert_eq!(human_duration(59).as_deref(), Some("меньше минуты"));
        assert_eq!(human_duration(60).as_deref(), Some("1 мин"));
        assert_eq!(human_duration(90).as_deref(), Some("1 мин"));
        assert_eq!(human_duration(120).as_deref(), Some("2 мин"));
        assert_eq!(human_duration(3600).as_deref(), Some("1 ч"));
        assert_eq!(human_duration(3660).as_deref(), Some("1 ч 1 мин"));
        assert_eq!(human_duration(3700).as_deref(), Some("1 ч 1 мин"));
        assert_eq!(human_duration(7200).as_deref(), Some("2 ч"));
    }

    #[test]
    fn percent_ticks_stay_quiet_until_rearm() {
        let mut s = State::new();
        assert_eq!(kinds(&decide(&mut s, true, 15, false, false)), vec![AlertKind::Low]);
        assert!(decide(&mut s, true, 14, false, false).is_empty());
        assert!(decide(&mut s, true, 20, false, false).is_empty());
        assert!(decide(&mut s, true, 21, false, false).is_empty());
        assert_eq!(kinds(&decide(&mut s, true, 14, false, false)), vec![AlertKind::Low]);
    }

    #[test]
    fn boot_charge_and_full_are_silent() {
        let mut s = State::new();
        assert!(ext(&mut s, 40, true, false, 0, 3700, 1.0, 30.0).is_empty());
        assert!(ext(&mut s, 41, true, false, 0, 3600, 1.2, 31.0).is_empty());
        let mut s = State::new();
        assert!(decide(&mut s, true, 100, false, true).is_empty());
        assert!(decide(&mut s, true, 100, false, true).is_empty());
        // Старт уже на зарядке молчит, но перегрев — предупреждение, не переход.
        let mut s = State::new();
        let a = ext(&mut s, 40, true, false, 0, 0, 1.0, 45.0);
        assert_eq!(kinds(&a), vec![AlertKind::Overheat]);
        let mut s = State::new();
        let a = ext(&mut s, 100, false, true, 0, 0, 0.0, 45.0);
        assert_eq!(kinds(&a), vec![AlertKind::Overheat]);
    }

    #[test]
    fn eta_appended_after_old_phrase() {
        let mut s = State::new();
        let a = ext(&mut s, 14, false, false, 90, 0, 0.0, 0.0);
        assert_eq!(kinds(&a), vec![AlertKind::Low]);
        assert_eq!(a[0].body, "Осталось 14% Хватит примерно на 1 мин.");
        assert_eq!(a[0].urgency, 1);
        assert!(ext(&mut s, 14, false, false, 3700, 0, 0.0, 0.0).is_empty());

        let mut s = State::new();
        let a = ext(&mut s, 4, false, false, 3700, 0, 0.0, 0.0);
        assert_eq!(kinds(&a), vec![AlertKind::Low, AlertKind::Critical]);
        assert_eq!(a[0].body, "Осталось 4% Хватит примерно на 1 ч 1 мин.");
        assert_eq!(a[1].body, "Осталось 4%. Подключите зарядку. Хватит примерно на 1 ч 1 мин.");
        assert_eq!(a[1].urgency, 2);

        let mut s = State::new();
        let a = ext(&mut s, 10, false, false, 30, 0, 0.0, 0.0);
        assert_eq!(a[0].body, "Осталось 10% Хватит примерно на меньше минуты.");

        let mut s = State::new();
        assert!(ext(&mut s, 40, false, false, 0, 0, 0.0, 0.0).is_empty());
        let a = ext(&mut s, 40, true, false, 100, 7200, 0.0, 0.0);
        assert_eq!(a[0].body, "Батарея заряжается, 40% До полной примерно 2 ч.");
        assert!(!a[0].body.contains("Медленная"));
    }

    #[test]
    fn zero_rate_is_not_slow_known_rate_is() {
        let mut s = State::new();
        assert!(ext(&mut s, 50, false, false, 0, 0, 0.0, 0.0).is_empty());
        let a = ext(&mut s, 50, true, false, 0, 0, 0.0, 0.0);
        assert_eq!(a[0].body, "Батарея заряжается, 50%");
        assert!(ext(&mut s, 51, true, false, 0, 0, 0.0, 0.0).is_empty());
        assert!(ext(&mut s, 52, true, false, 0, 90, 2.5, 0.0).is_empty());

        let mut s = State::new();
        assert!(ext(&mut s, 40, false, false, 0, 0, 0.0, 0.0).is_empty());
        let a = ext(&mut s, 40, true, false, 0, 3700, 2.0, 0.0);
        assert_eq!(kinds(&a), vec![AlertKind::Charging]);
        assert_eq!(a[0].body, "Батарея заряжается, 40% До полной примерно 1 ч 1 мин. Медленная зарядка.");
        assert_eq!(a[0].urgency, 0);
        assert!(ext(&mut s, 41, true, false, 0, 3600, 1.1, 0.0).is_empty());
    }

    #[test]
    fn slow_learned_later_updates_once() {
        let mut s = State::new();
        assert!(ext(&mut s, 55, false, false, 0, 0, 0.0, 0.0).is_empty());
        let a = ext(&mut s, 55, true, false, 0, 0, 0.0, 0.0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].body, "Батарея заряжается, 55%");
        let a = ext(&mut s, 55, true, false, 0, 90, 1.5, 0.0);
        assert_eq!(kinds(&a), vec![AlertKind::Charging]);
        assert_eq!(a[0].body, "Батарея заряжается, 55% До полной примерно 1 мин. Медленная зарядка.");
        assert_eq!(a[0].sound_name, "power-plug");
        assert!(ext(&mut s, 56, true, false, 0, 80, 1.2, 0.0).is_empty());
        assert!(ext(&mut s, 57, true, false, 0, 70, 2.4, 0.0).is_empty());
        assert!(ext(&mut s, 57, true, false, 0, 70, 0.0, 0.0).is_empty());
        assert!(ext(&mut s, 58, true, false, 0, 60, 1.0, 0.0).is_empty());
        // Отключили — снова можно сказать, уже со словами о медленной.
        let a = ext(&mut s, 58, false, false, 0, 0, 0.0, 0.0);
        assert!(a.is_empty());
        let a = ext(&mut s, 58, true, false, 0, 0, 1.0, 0.0);
        assert_eq!(a[0].body, "Батарея заряжается, 58% Медленная зарядка.");
        assert!(ext(&mut s, 59, true, false, 0, 0, 0.8, 0.0).is_empty());
    }

    #[test]
    fn overheat_once_until_cool_or_absent() {
        let mut s = State::new();
        let a = ext(&mut s, 80, false, false, 0, 0, 0.0, 45.0);
        assert_eq!(kinds(&a), vec![AlertKind::Overheat]);
        assert_eq!(a[0].summary, "Батарея перегрета");
        assert_eq!(a[0].body, "Температура 45°. Отключите зарядку и дайте остыть.");
        assert_eq!(a[0].urgency, 2);
        assert_eq!(a[0].expire_ms, 0);
        assert_eq!(a[0].sound_name, "alarm-clock-elapsed");
        assert!(a[0].vibrate);
        assert_eq!(a[0].actions, ["default", "Открыть"].as_slice());
        assert!(ext(&mut s, 80, false, false, 0, 0, 0.0, 46.0).is_empty());
        // 40 и неизвестный 0 защёлку не снимают.
        assert!(ext(&mut s, 80, false, false, 0, 0, 0.0, 40.0).is_empty());
        assert!(ext(&mut s, 80, false, false, 0, 0, 0.0, 0.0).is_empty());
        assert!(ext(&mut s, 80, false, false, 0, 0, 0.0, 46.0).is_empty());
        assert!(ext(&mut s, 80, false, false, 0, 0, 0.0, 39.0).is_empty());
        let a = ext(&mut s, 80, false, false, 0, 0, 0.0, 45.0);
        assert_eq!(kinds(&a), vec![AlertKind::Overheat]);
        // На зарядке второе предупреждение тоже не шлётся, только тост подключения.
        let plugged = ext(&mut s, 79, true, false, 0, 0, 5.0, 50.0);
        assert_eq!(kinds(&plugged), vec![AlertKind::Charging]);
        assert!(ext(&mut s, 79, true, false, 0, 0, 4.0, 51.0).is_empty());
        assert!(step_ext(&mut s, false, 0, false, false, 0, 0, 0.0, 0.0).is_empty());
        let a = ext(&mut s, 70, false, false, 0, 0, 0.0, 47.9);
        assert_eq!(kinds(&a), vec![AlertKind::Overheat]);
        assert_eq!(a[0].body, "Температура 47°. Отключите зарядку и дайте остыть.");
    }

    #[test]
    fn overheat_on_discharge_and_with_critical() {
        let mut s = State::new();
        let a = ext(&mut s, 4, false, false, 0, 0, 0.0, 45.0);
        assert_eq!(kinds(&a), vec![AlertKind::Low, AlertKind::Critical, AlertKind::Overheat]);
        assert_eq!(a[1].actions, ["default", "Открыть"].as_slice());
        assert!(ext(&mut s, 3, false, false, 0, 0, 0.0, 46.0).is_empty());
    }

    #[test]
    fn sounds_vibrate_actions_follow_kind() {
        let mut s = State::new();
        let low = decide(&mut s, true, 10, false, false);
        assert_eq!(low[0].body, "Осталось 10%");
        assert_eq!(low[0].sound_name, "dialog-warning");
        assert!(low[0].vibrate);
        assert!(low[0].actions.is_empty());
        assert_eq!(low[0].urgency, 1);

        let crit = decide(&mut s, true, 4, false, false);
        assert_eq!(crit[0].kind, AlertKind::Critical);
        assert_eq!(crit[0].sound_name, "alarm-clock-elapsed");
        assert!(crit[0].vibrate);
        assert_eq!(crit[0].actions, ["default", "Открыть"].as_slice());
        assert_eq!(crit[0].urgency, 2);

        let ch = decide(&mut s, true, 4, true, false);
        assert_eq!(ch[0].kind, AlertKind::Charging);
        assert_eq!(ch[0].body, "Батарея заряжается, 4%");
        assert_eq!(ch[0].sound_name, "power-plug");
        assert!(ch[0].vibrate);
        assert!(ch[0].actions.is_empty());
        assert_eq!(ch[0].urgency, 0);

        let full = decide(&mut s, true, 100, false, true);
        assert_eq!(full[0].kind, AlertKind::Full);
        assert_eq!(full[0].body, "Можно отключить зарядку.");
        assert_eq!(full[0].sound_name, "complete");
        assert!(!full[0].vibrate);
        assert!(full[0].actions.is_empty());
        assert_eq!(full[0].urgency, 0);
    }

    #[test]
    fn sysfs_with_temp_is_still_absent() {
        let hot = BatteryStatus {
            present: true,
            percent: 50.0,
            charging: true,
            source: "sysfs",
            energy_rate_w: 1.0,
            temperature_c: 60.0,
            ..Default::default()
        };
        assert_eq!(observation(&hot).0, false);
        let mut s = State::new();
        assert!(decide(&mut s, false, 0, false, false).is_empty());
    }

    #[test]
    fn display_props_ignore_time_ticks_only() {
        for k in ["Percentage", "State", "IsPresent", "Temperature", "EnergyRate"] {
            assert!(display_prop_matters(k), "{k}");
        }
        for k in ["TimeToEmpty", "TimeToFull", "Voltage", "IconName", "UpdateTime", "temperature"] {
            assert!(!display_prop_matters(k), "{k}");
        }
    }
}
