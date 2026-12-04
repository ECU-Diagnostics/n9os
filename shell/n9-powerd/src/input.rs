//! Кнопки через evdev без EVIOCGRAB.
//! Один KEY_* часто торчит на двух platform-узлах (gpio-keys и pwrkey) — слушаем один,
//! иначе шаг громкости удваивается. Гарнитура и USB/BT-клавиатура остаются.

use crate::logic::Key;
use crate::msg::Msg;
use evdev::{Device, EventSummary, KeyCode};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// Устройство, которое `select` может разобрать без `/dev/input`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevInfo {
    pub id: usize,
    pub name: String,
    pub keys: Vec<Key>,
    /// Число всех клавиш в supported_keys, не только интересных.
    pub key_count: usize,
    /// Есть и KEY_A, и KEY_Z.
    pub has_alpha: bool,
}

const EXTERNAL_MARKS: &[&str] = &[
    "headset",
    "headphone",
    "earphone",
    "consumer",
    "avrcp",
    "bluetooth",
    "hid",
    "keyboard",
    "keypad",
];

fn tracked() -> [(KeyCode, Key); 5] {
    [
        (KeyCode::KEY_POWER, Key::Power),
        (KeyCode::KEY_VOLUMEUP, Key::VolUp),
        (KeyCode::KEY_VOLUMEDOWN, Key::VolDown),
        (KeyCode::KEY_BRIGHTNESSUP, Key::BrightUp),
        (KeyCode::KEY_BRIGHTNESSDOWN, Key::BrightDown),
    ]
}

fn code_of(key: Key) -> KeyCode {
    match key {
        Key::Power => KeyCode::KEY_POWER,
        Key::VolUp => KeyCode::KEY_VOLUMEUP,
        Key::VolDown => KeyCode::KEY_VOLUMEDOWN,
        Key::BrightUp => KeyCode::KEY_BRIGHTNESSUP,
        Key::BrightDown => KeyCode::KEY_BRIGHTNESSDOWN,
    }
}

fn is_tracked(key: Key) -> bool {
    match key {
        Key::Power | Key::VolUp | Key::VolDown | Key::BrightUp | Key::BrightDown => true,
    }
}

/// keyboard и external могут совпасть. platform — ни то, ни другое.
fn is_keyboard(d: &DevInfo) -> bool {
    d.has_alpha && d.key_count >= 40
}

fn is_external(d: &DevInfo) -> bool {
    let name = d.name.to_lowercase();
    EXTERNAL_MARKS.iter().any(|m| name.contains(m))
}

fn is_platform(d: &DevInfo) -> bool {
    !is_keyboard(d) && !is_external(d)
}

/// Меньше — лучше. pwrkey, затем pon, затем power, затем key_count, затем id.
fn power_rank(d: &DevInfo) -> (u8, usize, usize) {
    let name = d.name.to_lowercase();
    let tier = if name.contains("pwrkey") {
        0
    } else if name.contains("pon") {
        1
    } else if name.contains("power") {
        2
    } else {
        3
    };
    (tier, d.key_count, d.id)
}

/// Меньше — лучше. Имя с volume или gpio (один уровень), затем key_count, затем id.
fn side_rank(d: &DevInfo) -> (u8, usize, usize) {
    let name = d.name.to_lowercase();
    let tier = if name.contains("volume") || name.contains("gpio") {
        0
    } else {
        1
    };
    (tier, d.key_count, d.id)
}

fn rank_of(key: Key) -> fn(&DevInfo) -> (u8, usize, usize) {
    match key {
        Key::Power => power_rank,
        Key::VolUp | Key::VolDown | Key::BrightUp | Key::BrightDown => side_rank,
    }
}

fn dedup_tracked(keys: &[Key]) -> Vec<Key> {
    let mut out = Vec::with_capacity(keys.len());
    for key in keys.iter().copied() {
        if is_tracked(key) && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

fn trimmed(d: &DevInfo) -> Option<DevInfo> {
    let keys = dedup_tracked(&d.keys);
    if keys.is_empty() {
        return None;
    }
    Some(DevInfo {
        id: d.id,
        name: d.name.clone(),
        keys,
        key_count: d.key_count,
        has_alpha: d.has_alpha,
    })
}

fn best_platform(devs: &[DevInfo], key: Key) -> Option<usize> {
    let rank = rank_of(key);
    let candidates: Vec<usize> = devs
        .iter()
        .enumerate()
        .filter(|(_, d)| is_platform(d) && d.keys.contains(&key))
        .map(|(i, _)| i)
        .collect();
    candidates
        .into_iter()
        .min_by(|&a, &b| rank(&devs[a]).cmp(&rank(&devs[b])))
}

/// `platforms_only`: громкость и яркость. Иначе (Power) снять клавишу и с keyboard/external.
fn strip_key(devs: &mut [DevInfo], key: Key, platforms_only: bool) {
    let Some(best) = best_platform(devs, key) else {
        return;
    };
    for (i, d) in devs.iter_mut().enumerate() {
        if i == best || (platforms_only && !is_platform(d)) {
            continue;
        }
        d.keys.retain(|k| *k != key);
    }
}

/// Копии с обрезанным `keys`. Пустые ключи в результат не входят. Порядок — по `id`.
pub fn select(devs: &[DevInfo]) -> Vec<DevInfo> {
    let mut out: Vec<DevInfo> = devs.iter().filter_map(trimmed).collect();
    for key in [
        Key::Power,
        Key::VolUp,
        Key::VolDown,
        Key::BrightUp,
        Key::BrightDown,
    ] {
        // Power снимается со всех, кроме лучшего platform. Остальные — только с прочих platform.
        strip_key(&mut out, key, key != Key::Power);
    }
    out.retain(|d| !d.keys.is_empty());
    out.sort_by_key(|d| d.id);
    out
}

fn dev_info(id: usize, dev: &Device) -> DevInfo {
    let name = dev.name().unwrap_or("?").to_string();
    let Some(supported) = dev.supported_keys() else {
        return DevInfo {
            id,
            name,
            keys: Vec::new(),
            key_count: 0,
            has_alpha: false,
        };
    };
    let key_count = supported.iter().count();
    let has_alpha = supported.contains(KeyCode::KEY_A) && supported.contains(KeyCode::KEY_Z);
    let mut keys = Vec::new();
    for (code, key) in tracked() {
        if supported.contains(code) {
            keys.push(key);
        }
    }
    DevInfo {
        id,
        name,
        keys,
        key_count,
        has_alpha,
    }
}

/// Поток на каждое устройство из `select`. Возвращает, сколько слушаем.
pub fn spawn_all(tx: &Sender<Msg>) -> usize {
    let mut slots = Vec::new();
    let mut infos = Vec::new();
    for (id, (path, dev)) in evdev::enumerate().enumerate() {
        let info = dev_info(id, &dev);
        slots.push(Some((path, dev)));
        infos.push(info);
    }
    let chosen = select(&infos);
    let mut n = 0;
    for info in chosen {
        let Some((path, dev)) = slots.get_mut(info.id).and_then(|s| s.take()) else {
            continue;
        };
        let map: Vec<(KeyCode, Key)> = info.keys.iter().copied().map(|k| (code_of(k), k)).collect();
        eprintln!(
            "n9-powerd: устройство {} ({}): {:?}",
            path.display(),
            info.name,
            info.keys
        );
        let tx = tx.clone();
        std::thread::Builder::new()
            .name(format!("evdev-{}", info.id))
            .spawn(move || read_loop(dev, map, tx))
            .ok();
        n += 1;
    }
    n
}

fn read_loop(mut dev: Device, map: Vec<(KeyCode, Key)>, tx: Sender<Msg>) {
    // fetch_events блокирует, пока fd блокирующий. value 0/1/2 уходит как есть.
    loop {
        match dev.fetch_events() {
            Ok(events) => {
                for ev in events {
                    if let EventSummary::Key(_, code, value) = ev.destructure() {
                        if let Some((_, key)) = map.iter().find(|m| m.0 == code) {
                            if tx.send(Msg::Key { key: *key, value }).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.raw_os_error() == Some(libc::ENODEV) => return,
            Err(e) => {
                eprintln!("n9-powerd: evdev: {e}");
                // Ошибка чтения не должна крутить пустой цикл.
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: usize, name: &str, keys: &[Key], key_count: usize, has_alpha: bool) -> DevInfo {
        DevInfo {
            id,
            name: name.to_string(),
            keys: keys.to_vec(),
            key_count,
            has_alpha,
        }
    }

    #[test]
    fn gpio_and_pwrkey_split_power_and_volume() {
        let got = select(&[
            dev(
                0,
                "gpio-keys",
                &[Key::Power, Key::VolUp, Key::VolDown],
                8,
                false,
            ),
            dev(1, "pm8941_pwrkey", &[Key::Power], 1, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "gpio-keys", &[Key::VolUp, Key::VolDown], 8, false),
                dev(1, "pm8941_pwrkey", &[Key::Power], 1, false),
            ]
        );
    }

    #[test]
    fn two_platform_volup_keep_one() {
        let got = select(&[
            dev(0, "misc", &[Key::VolUp], 2, false),
            dev(1, "other", &[Key::VolUp], 9, false),
        ]);
        assert_eq!(got, vec![dev(0, "misc", &[Key::VolUp], 2, false)]);
    }

    #[test]
    fn gpio_and_headset_both_keep_volup() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::VolUp], 8, false),
            dev(1, "Headset", &[Key::VolUp], 4, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "gpio-keys", &[Key::VolUp], 8, false),
                dev(1, "Headset", &[Key::VolUp], 4, false),
            ]
        );
    }

    #[test]
    fn keyboard_loses_power_keeps_volup() {
        let got = select(&[
            dev(0, "Internal", &[Key::VolUp, Key::Power], 80, true),
            dev(1, "gpio-keys", &[Key::Power, Key::VolUp], 8, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "Internal", &[Key::VolUp], 80, true),
                dev(1, "gpio-keys", &[Key::Power, Key::VolUp], 8, false),
            ]
        );
    }

    #[test]
    fn keyboard_power_kept_without_platform() {
        let src = dev(0, "Internal", &[Key::Power], 80, true);
        assert_eq!(select(&[src.clone()]), vec![src]);
    }

    #[test]
    fn mouse_without_interesting_keys_dropped() {
        assert!(select(&[dev(0, "Logitech Mouse", &[], 5, false)]).is_empty());
    }

    #[test]
    fn platform_brightness_up_kept() {
        let src = dev(0, "gpio-keys", &[Key::BrightUp], 3, false);
        assert_eq!(select(&[src.clone()]), vec![src]);
    }

    #[test]
    fn power_only_loser_platform_dropped() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::Power], 8, false),
            dev(1, "pm8941_pwrkey", &[Key::Power], 1, false),
        ]);
        assert_eq!(got, vec![dev(1, "pm8941_pwrkey", &[Key::Power], 1, false)]);
    }

    #[test]
    fn power_priority_pwrkey_over_pon_over_power_over_count() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::Power], 1, false),
            dev(1, "Power Button", &[Key::Power], 1, false),
            dev(2, "qpnp_pon", &[Key::Power], 1, false),
            dev(3, "pm8941_pwrkey", &[Key::Power], 9, false),
        ]);
        assert_eq!(got, vec![dev(3, "pm8941_pwrkey", &[Key::Power], 9, false)]);
    }

    #[test]
    fn power_pon_beats_power_word_despite_key_count() {
        let got = select(&[
            dev(0, "Power Button", &[Key::Power], 1, false),
            dev(1, "qpnp_pon", &[Key::Power], 20, false),
        ]);
        assert_eq!(got, vec![dev(1, "qpnp_pon", &[Key::Power], 20, false)]);
    }

    #[test]
    fn power_word_beats_bare_smaller_key_count() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::Power], 1, false),
            dev(1, "Power Button", &[Key::Power], 50, false),
        ]);
        assert_eq!(got, vec![dev(1, "Power Button", &[Key::Power], 50, false)]);
    }

    #[test]
    fn power_same_tier_smaller_key_count_then_id() {
        let got = select(&[
            dev(2, "aaa", &[Key::Power], 5, false),
            dev(1, "bbb", &[Key::Power], 5, false),
            dev(0, "ccc", &[Key::Power], 9, false),
        ]);
        assert_eq!(got, vec![dev(1, "bbb", &[Key::Power], 5, false)]);
    }

    #[test]
    fn vol_marker_beats_smaller_key_count() {
        let got = select(&[
            dev(0, "misc", &[Key::VolUp], 1, false),
            dev(1, "gpio-keys", &[Key::VolUp], 40, false),
        ]);
        assert_eq!(got, vec![dev(1, "gpio-keys", &[Key::VolUp], 40, false)]);
    }

    #[test]
    fn vol_both_markers_smaller_key_count_then_id() {
        let got = select(&[
            dev(2, "gpio-keys", &[Key::VolUp], 4, false),
            dev(1, "volume-keys", &[Key::VolUp], 4, false),
            dev(0, "gpio-big", &[Key::VolUp], 8, false),
        ]);
        assert_eq!(got, vec![dev(1, "volume-keys", &[Key::VolUp], 4, false)]);
    }

    /// `volume` и `gpio` — один уровень, не «volume важнее gpio».
    #[test]
    fn volume_and_gpio_marks_are_equal_tier() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::VolUp], 4, false),
            dev(1, "volume-keys", &[Key::VolUp], 4, false),
        ]);
        assert_eq!(got, vec![dev(0, "gpio-keys", &[Key::VolUp], 4, false)]);
        let fewer = select(&[
            dev(0, "volume-keys", &[Key::VolDown], 10, false),
            dev(1, "gpio-keys", &[Key::VolDown], 3, false),
        ]);
        assert_eq!(fewer, vec![dev(1, "gpio-keys", &[Key::VolDown], 3, false)]);
    }

    /// Имена с Note 9, биты не пересекаются: все три узла нужны.
    #[test]
    fn note9_disjoint_power_resin_gpio_all_kept() {
        let got = select(&[
            dev(0, "pm8941_pwrkey", &[Key::Power], 1, false),
            dev(1, "pm8941_resin", &[Key::VolDown], 1, false),
            dev(2, "gpio-keys", &[Key::VolUp], 8, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "pm8941_pwrkey", &[Key::Power], 1, false),
                dev(1, "pm8941_resin", &[Key::VolDown], 1, false),
                dev(2, "gpio-keys", &[Key::VolUp], 8, false),
            ]
        );
    }

    /// Если VolDown объявлен и resin, и gpio — остаётся gpio (метка имени).
    #[test]
    fn note9_overlapping_voldown_prefers_gpio_power_prefers_pwrkey() {
        let got = select(&[
            dev(0, "pm8941_pwrkey", &[Key::Power], 1, false),
            dev(1, "pm8941_resin", &[Key::VolDown], 1, false),
            dev(
                2,
                "gpio-keys",
                &[Key::Power, Key::VolUp, Key::VolDown],
                8,
                false,
            ),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "pm8941_pwrkey", &[Key::Power], 1, false),
                dev(2, "gpio-keys", &[Key::VolUp, Key::VolDown], 8, false),
            ]
        );
    }

    #[test]
    fn volup_and_voldown_chosen_independently() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::VolUp, Key::VolDown], 8, false),
            dev(1, "volume", &[Key::VolUp], 2, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "gpio-keys", &[Key::VolDown], 8, false),
                dev(1, "volume", &[Key::VolUp], 2, false),
            ]
        );
    }

    #[test]
    fn each_external_mark_keeps_volume_beside_platform() {
        for name in [
            "Headset",
            "HeadPhone",
            "Earphone",
            "Consumer Control",
            "AVRCP",
            "BlueTooth",
            "vendor HID",
            "Laptop Keyboard",
            "Side Keypad",
        ] {
            let got = select(&[
                dev(0, "gpio-keys", &[Key::VolUp], 8, false),
                dev(1, name, &[Key::VolUp], 4, false),
            ]);
            assert_eq!(got.len(), 2, "{name}");
            assert_eq!(got[0].keys, vec![Key::VolUp], "{name}");
            assert_eq!(got[1].keys, vec![Key::VolUp], "{name}");
        }
    }

    #[test]
    fn name_keyboard_is_external_even_without_alpha() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::VolUp, Key::Power], 8, false),
            dev(1, "Foo Keyboard", &[Key::VolUp, Key::Power], 10, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "gpio-keys", &[Key::VolUp, Key::Power], 8, false),
                dev(1, "Foo Keyboard", &[Key::VolUp], 10, false),
            ]
        );
    }

    #[test]
    fn alpha_below_40_is_platform_and_deduped() {
        let got = select(&[
            dev(0, "internal", &[Key::VolUp], 39, true),
            dev(1, "internal-b", &[Key::VolUp], 39, true),
        ]);
        assert_eq!(got, vec![dev(0, "internal", &[Key::VolUp], 39, true)]);
    }

    #[test]
    fn alpha_at_40_is_keyboard_volume_not_deduped() {
        let got = select(&[
            dev(0, "kbd-a", &[Key::VolUp], 40, true),
            dev(1, "kbd-b", &[Key::VolUp], 80, true),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "kbd-a", &[Key::VolUp], 40, true),
                dev(1, "kbd-b", &[Key::VolUp], 80, true),
            ]
        );
    }

    #[test]
    fn many_keys_without_alpha_is_platform() {
        let got = select(&[
            dev(0, "Dell", &[Key::VolUp], 100, false),
            dev(1, "Other", &[Key::VolUp], 100, false),
        ]);
        assert_eq!(got, vec![dev(0, "Dell", &[Key::VolUp], 100, false)]);
    }

    #[test]
    fn external_power_kept_without_platform() {
        let src = dev(0, "Headset", &[Key::Power], 2, false);
        assert_eq!(select(&[src.clone()]), vec![src]);
    }

    #[test]
    fn external_power_stripped_when_platform_has_power() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::Power], 4, false),
            dev(1, "Headset", &[Key::Power], 2, false),
        ]);
        assert_eq!(got, vec![dev(0, "gpio-keys", &[Key::Power], 4, false)]);
    }

    #[test]
    fn keyboard_keeps_volume_and_brightness_loses_power() {
        let got = select(&[
            dev(
                0,
                "usb",
                &[
                    Key::Power,
                    Key::VolUp,
                    Key::VolDown,
                    Key::BrightUp,
                    Key::BrightDown,
                ],
                80,
                true,
            ),
            dev(
                1,
                "gpio-keys",
                &[
                    Key::Power,
                    Key::VolUp,
                    Key::VolDown,
                    Key::BrightUp,
                    Key::BrightDown,
                ],
                8,
                false,
            ),
        ]);
        assert_eq!(
            got,
            vec![
                dev(
                    0,
                    "usb",
                    &[Key::VolUp, Key::VolDown, Key::BrightUp, Key::BrightDown],
                    80,
                    true,
                ),
                dev(
                    1,
                    "gpio-keys",
                    &[
                        Key::Power,
                        Key::VolUp,
                        Key::VolDown,
                        Key::BrightUp,
                        Key::BrightDown
                    ],
                    8,
                    false,
                ),
            ]
        );
    }

    #[test]
    fn two_platform_brightness_keep_one_external_kept() {
        let got = select(&[
            dev(0, "gpio-keys", &[Key::BrightUp, Key::BrightDown], 6, false),
            dev(1, "panel", &[Key::BrightUp, Key::BrightDown], 2, false),
            dev(2, "Headset", &[Key::BrightUp, Key::BrightDown], 3, false),
            dev(3, "usb", &[Key::BrightUp], 80, true),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "gpio-keys", &[Key::BrightUp, Key::BrightDown], 6, false),
                dev(2, "Headset", &[Key::BrightUp, Key::BrightDown], 3, false),
                dev(3, "usb", &[Key::BrightUp], 80, true),
            ]
        );
    }

    #[test]
    fn brightness_down_independent_and_same_rank_as_volume() {
        let got = select(&[
            dev(0, "misc", &[Key::BrightDown], 1, false),
            dev(1, "gpio-keys", &[Key::BrightDown], 30, false),
            dev(2, "Headset", &[Key::BrightUp], 2, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(1, "gpio-keys", &[Key::BrightDown], 30, false),
                dev(2, "Headset", &[Key::BrightUp], 2, false),
            ]
        );
    }

    #[test]
    fn names_matched_case_insensitive() {
        let got = select(&[
            dev(0, "GPIO-KEYS", &[Key::Power, Key::VolUp], 8, false),
            dev(1, "PM8941_PWRKEY", &[Key::Power], 1, false),
            dev(2, "HEADSET", &[Key::VolUp], 3, false),
        ]);
        assert_eq!(
            got,
            vec![
                dev(0, "GPIO-KEYS", &[Key::VolUp], 8, false),
                dev(1, "PM8941_PWRKEY", &[Key::Power], 1, false),
                dev(2, "HEADSET", &[Key::VolUp], 3, false),
            ]
        );
    }

    #[test]
    fn result_sorted_by_id_not_input_order() {
        let got = select(&[
            dev(5, "Headset", &[Key::VolUp], 2, false),
            dev(3, "usb keyboard", &[Key::VolDown], 80, true),
            dev(1, "gpio-keys", &[Key::VolUp], 8, false),
        ]);
        assert_eq!(got.iter().map(|d| d.id).collect::<Vec<_>>(), vec![1, 3, 5]);
    }

    #[test]
    fn duplicate_keys_deduped_input_not_mutated() {
        let src = vec![dev(
            0,
            "gpio-keys",
            &[Key::VolUp, Key::VolUp, Key::Power],
            4,
            false,
        )];
        let snapshot = src.clone();
        assert_eq!(
            select(&src),
            vec![dev(0, "gpio-keys", &[Key::VolUp, Key::Power], 4, false)]
        );
        assert_eq!(src, snapshot);
    }

    #[test]
    fn empty_input() {
        assert!(select(&[]).is_empty());
    }
}
