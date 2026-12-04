//! Маленькие парсеры конфигов: `key = value` (session.conf) и `KEY=VALUE` (session.env).

use std::collections::BTreeMap;

/// Кто обслуживает звонки/SMS в сессии n9.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Provider {
    /// KDE-демоны (kde-telephony-daemon, modem-daemon, spacebar-daemon) — как в Plasma.
    Kde,
    /// Наши n9-dialer / n9-sms --daemon.
    N9,
    /// Оба (только для отладки: будут дубли уведомлений/экранов).
    Both,
    None,
}

impl Provider {
    pub fn parse(s: &str) -> Option<Provider> {
        match s.trim() {
            "kde" => Some(Provider::Kde),
            "n9" => Some(Provider::N9),
            "both" => Some(Provider::Both),
            "none" => Some(Provider::None),
            _ => None,
        }
    }
    pub fn kde(self) -> bool {
        matches!(self, Provider::Kde | Provider::Both)
    }
    pub fn n9(self) -> bool {
        matches!(self, Provider::N9 | Provider::Both)
    }
}

#[derive(Debug, Clone)]
pub struct Conf {
    pub dialer: Provider,
    pub sms: Provider,
    pub comp: String,
    pub comp_args: Vec<String>,
}

impl Default for Conf {
    fn default() -> Self {
        // Переходный период: звонки и SMS остаются на KDE-демонах.
        Conf { dialer: Provider::Kde, sms: Provider::Kde, comp: "/usr/bin/n9-comp".into(), comp_args: vec![] }
    }
}

fn strip_comment(l: &str) -> &str {
    match l.find('#') {
        Some(i) => &l[..i],
        None => l,
    }
}

pub fn parse_conf(s: &str) -> Conf {
    let mut c = Conf::default();
    for l in s.lines() {
        let l = strip_comment(l).trim();
        let Some((k, v)) = l.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "dialer" => {
                if let Some(p) = Provider::parse(v) {
                    c.dialer = p
                }
            }
            "sms" => {
                if let Some(p) = Provider::parse(v) {
                    c.sms = p
                }
            }
            "comp" if !v.is_empty() => c.comp = v.to_string(),
            "comp_args" => c.comp_args = v.split_whitespace().map(String::from).collect(),
            _ => {}
        }
    }
    c
}

/// `KEY=VALUE`, допускаются `export `, кавычки и комментарии на отдельных строках.
pub fn parse_env(s: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for l in s.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let l = l.strip_prefix("export ").unwrap_or(l);
        let Some((k, v)) = l.split_once('=') else { continue };
        let k = k.trim();
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let mut v = v.trim();
        if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
            v = &v[1..v.len() - 1];
        }
        m.insert(k.to_string(), v.to_string());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf_defaults_and_overrides() {
        let c = parse_conf("");
        assert_eq!(c.dialer, Provider::Kde);
        assert_eq!(c.sms, Provider::Kde);
        let c = parse_conf("dialer = n9 # свой\nsms=both\nbogus=1\ncomp=/x/comp\ncomp_args = --a  --b");
        assert_eq!(c.dialer, Provider::N9);
        assert!(c.sms.kde() && c.sms.n9());
        assert_eq!(c.comp, "/x/comp");
        assert_eq!(c.comp_args, vec!["--a", "--b"]);
        // неверное значение не ломает дефолт
        assert_eq!(parse_conf("dialer = wat").dialer, Provider::Kde);
    }

    #[test]
    fn env_parse() {
        let m = parse_env("# c\nexport A=1\nB=\"two words\"\nC='x'\nbad key=1\n=3\nD=\n");
        assert_eq!(m["A"], "1");
        assert_eq!(m["B"], "two words");
        assert_eq!(m["C"], "x");
        assert_eq!(m["D"], "");
        assert!(!m.contains_key("bad key"));
        assert_eq!(m.len(), 4);
    }

    /// Пакетный session.env: Qt-приложения должны получать Breeze-тему (kde), а не "generic"
    /// (Fusion-палитра и «Sans Serif 9»), и не должны получать принудительный IM-модуль:
    /// ввод идёт через text-input-v3 штатным QWaylandInputContext.
    #[test]
    fn packaged_env_sets_qt_theme_and_no_im_module() {
        let m = parse_env(include_str!("../packaging/etc/session.env"));
        assert_eq!(m["QT_QPA_PLATFORM"], "wayland");
        assert_eq!(m["QT_QPA_PLATFORMTHEME"], "kde");
        assert_eq!(m["QT_QUICK_CONTROLS_STYLE"], "org.kde.breeze");
        assert!(!m.contains_key("QT_IM_MODULE"));
        assert!(!m.contains_key("QT_SCALE_FACTOR"), "масштаб задаёт композитор (fractional-scale)");
    }

    #[test]
    fn packaged_portals_conf_prefers_kde_settings() {
        let s = include_str!("../packaging/etc/xdg-desktop-portal/n9-portals.conf");
        assert!(s.contains("[preferred]"));
        assert!(s.lines().any(|l| l == "org.freedesktop.impl.portal.Settings=kde;gtk"));
    }
}
