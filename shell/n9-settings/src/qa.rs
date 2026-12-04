#[cfg(test)]
mod tests {
    #[test]
    fn mask_imei_digits_only() {
        assert_eq!(crate::modem::mask_imei("123456789012345"), "•••••••••••2345");
        assert_eq!(crate::modem::mask_imei("123"), "недоступно");
        assert_eq!(crate::modem::mask_imei("1234567"), "недоступно");
        assert_eq!(crate::modem::mask_imei("12345678"), "••••5678");
        assert_eq!(crate::modem::mask_imei("12345678901234567"), "•••••••••••••4567");
        assert_eq!(crate::modem::mask_imei("123456789012345678"), "недоступно");
        // только цифры: 351234567890123 (15), хвост 0123, 11 точек
        assert_eq!(crate::modem::mask_imei("35 123456 789012 3"), "•••••••••••0123");
    }

    #[test]
    fn nmcli_radio_wifi_on_wwan_off() {
        let (wifi, wwan) = crate::nm::parse_nmcli_radio("enabled:enabled:enabled:disabled");
        assert!(wifi);
        assert!(!wwan);
    }

    #[test]
    fn nmcli_wifi_unescapes_bssid() {
        let aps = crate::nm::parse_nmcli_wifi("*:n9-home:86:WPA2:AA\\:BB\\:CC\\:DD\\:EE\\:FF");
        assert_eq!(aps.len(), 1);
        let ap = &aps[0];
        assert_eq!(ap.ssid, "n9-home");
        assert_eq!(ap.signal, 86);
        assert!(ap.active);
        assert_eq!(ap.bssid, "AA:BB:CC:DD:EE:FF");
        assert!(ap.bssid.contains("AA:BB"));
        assert!(!ap.bssid.contains('\\'));
    }

    #[test]
    fn wpctl_volume_muted() {
        let (vol, muted) = crate::audio::parse_wpctl_volume("Volume: 0.40 [MUTED]");
        assert!((vol - 0.40_f32).abs() < 0.001);
        assert!(muted);
    }

    #[test]
    fn power_toml_theme_always_dark() {
        let light = crate::powercfg::parse_power_toml(
            "theme = \"light\"\nbrightness = 0.5\nscreen_timeout_secs = 15\n",
        );
        assert_eq!(light.theme, "light");
        assert!((light.brightness - 0.5_f32).abs() < 0.001);
        assert_eq!(light.screen_timeout_secs, 15);
        let light_text = crate::powercfg::format_power_toml(&light);
        assert!(light_text.contains("theme = \"light\""));
        assert!(!light_text.contains("theme = \"dark\""));
        let light_again = crate::powercfg::parse_power_toml(&light_text);
        assert_eq!(light_again.theme, "light");
        assert!((light_again.brightness - light.brightness).abs() < 0.001);
        assert_eq!(light_again.screen_timeout_secs, light.screen_timeout_secs);

        let dark = crate::powercfg::parse_power_toml(
            "theme = \"dark\"\nbrightness = 0.5\nscreen_timeout_secs = 15\n",
        );
        assert_eq!(dark.theme, "dark");
        let dark_text = crate::powercfg::format_power_toml(&dark);
        assert!(dark_text.contains("theme = \"dark\""));
        assert!(!dark_text.contains("light"));
        let dark_again = crate::powercfg::parse_power_toml(&dark_text);
        assert_eq!(dark_again.theme, "dark");
        assert!((dark_again.brightness - 0.5_f32).abs() < 0.001);
        assert_eq!(dark_again.screen_timeout_secs, 15);
    }

    #[test]
    fn timeout_labels() {
        assert_eq!(crate::powercfg::timeout_label(0), "Никогда");
        assert_eq!(crate::powercfg::timeout_label(60), "1 минута");
    }

    #[test]
    fn format_bytes_decimal_comma() {
        assert_eq!(crate::storage::format_bytes(22_000_000_000), "22,0 ГБ");
        assert_eq!(crate::storage::format_bytes(1_500_000), "1,5 МБ");
    }

    #[test]
    fn desktop_ru_name_and_nodisplay() {
        let hidden = "[Desktop Entry]\nType=Application\nName=Phone\nName[ru]=Телефон\nNoDisplay=true\n";
        assert!(crate::apps::parse_desktop("phone", hidden).is_none());
        let shown = "[Desktop Entry]\nType=Application\nName=Phone\nName[ru]=Телефон\nExec=n9-dialer\n";
        let app = crate::apps::parse_desktop("n9-dialer", shown).expect("desktop");
        assert_eq!(app.name, "Телефон");
        assert_eq!(app.id, "n9-dialer");
    }

    #[test]
    fn timedatectl_show() {
        let text = "\
Timezone=Asia/Yekaterinburg
NTP=yes
NTPSynchronized=yes
LocalRTC=no
TimeUSec=x
";
        let info = crate::datetime_info::parse_timedatectl_show(text);
        assert_eq!(info.timezone, "Asia/Yekaterinburg");
        assert!(info.ntp);
        assert!(info.ntp_synchronized);
        assert!(!info.local_rtc);
    }

    #[test]
    fn os_release_pretty_and_version() {
        let text = "PRETTY_NAME=\"Arch Linux ARM\"\nVERSION_ID=rolling\n";
        let (pretty, version) = crate::about::parse_os_release(text);
        assert_eq!(pretty, "Arch Linux ARM");
        assert_eq!(version, "rolling");
    }

    #[test]
    fn btrfs_keeps_only_snapshots() {
        let text = "\
ID 256 gen 9 top level 5 path rootfs
ID 300 gen 20 top level 5 path .snapshots/20261025-090000-pacman
";
        let snaps = crate::storage::parse_btrfs_subvol_list(text);
        assert!(snaps.iter().any(|s| s.path == ".snapshots/20261025-090000-pacman"));
        assert!(snaps.iter().all(|s| s.path.contains("snapshots")));
        assert!(!snaps.iter().any(|s| s.path.contains("rootfs")));
    }

    #[test]
    fn upower_discharging() {
        let b = crate::upower::parse_upower_text("percentage: 76%\nstate: discharging\n");
        assert!((b.percent - 76.0_f32).abs() < 0.05);
        assert_eq!(b.status, crate::upower::BatteryStatus::Discharging);
    }

    #[test]
    fn bluetoothctl_device_line() {
        let devs = crate::bluez::parse_bluetoothctl_devices("Device AA:BB:CC:DD:EE:10 n9-buds\n");
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "n9-buds");
        assert_eq!(devs[0].address, "AA:BB:CC:DD:EE:10");
    }

    #[test]
    fn nav_push_pop_scroll() {
        let mut nav = crate::nav::Nav::new();
        assert_eq!(nav.current(), crate::nav::Screen::Home);
        nav.push(crate::nav::Screen::Battery);
        assert_eq!(nav.current(), crate::nav::Screen::Battery);
        nav.pop();
        assert_eq!(nav.current(), crate::nav::Screen::Home);
        nav.set(crate::nav::Screen::Sound);
        assert_eq!(nav.current(), crate::nav::Screen::Sound);
        nav.add_scroll(-50.0, 40.0);
        assert!(nav.scroll() >= 0.0);
        assert!((nav.scroll() - 0.0).abs() < 0.001);
        nav.add_scroll(1_000.0, 40.0);
        assert!(nav.scroll() <= 40.0);
        assert!((nav.scroll() - 40.0).abs() < 0.001);
    }

    #[test]
    fn sound_toml_roundtrip() {
        let src = crate::audio::SoundConfig {
            media: 0.4,
            ring: 0.7,
            muted: true,
            ringtone: "n9".into(),
        };
        let back = crate::audio::parse_sound_toml(&crate::audio::format_sound_toml(&src));
        assert!((back.media - 0.4_f32).abs() < 0.001);
        assert!(back.muted);
    }

    #[test]
    fn ime_commit_masks_secret() {
        let mut buf = String::new();
        crate::ime::apply_commit(&mut buf, "ab");
        assert_eq!(crate::ime::mask_secret(&buf), "••");
        assert_eq!(crate::ime::mask_secret("ab"), "••");
    }
}
