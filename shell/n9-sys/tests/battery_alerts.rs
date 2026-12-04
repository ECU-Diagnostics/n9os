//! Публичная машина предупреждений батареи. Без D-Bus и без sysfs.
use n9_sys::battery::{decide, AlertKind, State, APP_ICON, APP_NAME, HINT_CATEGORY, THRESHOLD_CRITICAL, THRESHOLD_LOW, THRESHOLD_REARM};

fn kinds(alerts: &[n9_sys::battery::Alert]) -> Vec<AlertKind> {
    alerts.iter().map(|a| a.kind).collect()
}

#[test]
fn thresholds_and_names() {
    assert_eq!((THRESHOLD_LOW, THRESHOLD_CRITICAL, THRESHOLD_REARM), (15, 5, 20));
    assert_eq!(APP_NAME, "Батарея");
    assert_eq!(APP_ICON, "battery");
    assert_eq!(HINT_CATEGORY, "device");
    assert!(!HINT_CATEGORY.contains("call"));
}

#[test]
fn alerts_follow_transitions() {
    // Старт на 10% разряда — Low сразу. Повтор той же выборки пуст.
    let mut s = State::new();
    let a = decide(&mut s, true, 10, false, false);
    assert_eq!(kinds(&a), vec![AlertKind::Low]);
    assert_eq!(a[0].summary, "Батарея разряжается");
    assert_eq!(a[0].body, "Осталось 10%");
    assert_eq!(a[0].urgency, 1);
    assert_eq!(a[0].expire_ms, 0);
    assert!(decide(&mut s, true, 10, false, false).is_empty());

    // Старт на 4% — Low и Critical.
    let mut s = State::new();
    let a = decide(&mut s, true, 4, false, false);
    assert_eq!(kinds(&a), vec![AlertKind::Low, AlertKind::Critical]);
    assert_eq!(a[1].summary, "Батарея почти разряжена");
    assert_eq!(a[1].body, "Осталось 4%. Подключите зарядку.");
    assert_eq!(a[1].urgency, 2);
    assert_eq!(a[1].expire_ms, 0);
    assert!(decide(&mut s, true, 4, false, false).is_empty());

    // Старт на зарядке — тишина. Дальше разряд 14% — Low.
    let mut s = State::new();
    assert!(decide(&mut s, true, 50, true, false).is_empty());
    let a = decide(&mut s, true, 14, false, false);
    assert_eq!(kinds(&a), vec![AlertKind::Low]);
    assert_eq!(a[0].body, "Осталось 14%");
    assert!(decide(&mut s, true, 14, false, false).is_empty());

    // Зарядка после low — «Зарядка» и перевооружение: новый разряд снова Low.
    let a = decide(&mut s, true, 14, true, false);
    assert_eq!(kinds(&a), vec![AlertKind::Charging]);
    assert_eq!(a[0].summary, "Зарядка");
    assert_eq!(a[0].body, "Батарея заряжается, 14%");
    assert_eq!(a[0].urgency, 0);
    assert_eq!(a[0].expire_ms, 8000);
    assert!(decide(&mut s, true, 14, true, false).is_empty());
    assert_eq!(kinds(&decide(&mut s, true, 14, false, false)), vec![AlertKind::Low]);

    // Full после зарядки — один раз. Повтор full пуст.
    let mut s = State::new();
    assert!(decide(&mut s, true, 60, true, false).is_empty());
    let a = decide(&mut s, true, 100, false, true);
    assert_eq!(kinds(&a), vec![AlertKind::Full]);
    assert_eq!(a[0].summary, "Батарея заряжена");
    assert_eq!(a[0].body, "Можно отключить зарядку.");
    assert_eq!(a[0].urgency, 0);
    assert_eq!(a[0].expire_ms, 8000);
    assert!(decide(&mut s, true, 100, false, true).is_empty());

    // Нет батареи — тишина и сброс: следующая зарядка снова «первая», без крика.
    assert!(decide(&mut s, false, 0, false, false).is_empty());
    assert!(decide(&mut s, true, 70, true, false).is_empty());
}
