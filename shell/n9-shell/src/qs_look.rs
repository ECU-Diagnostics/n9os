// КОНТРАКТ: tiles, on_tap, poll.
// Плитки: тёмный режим (ord 8), ночной цвет (9), не беспокоить (10), масштаб (18).
// Масштаб: по кругу 2.75 «крупно» → 2.25 «средне» → 1.75 «мелко» (как плитка KDE). Применяет n9-comp
// на лету (Comp1.SetScale); запоминается в ~/.config/n9/scale и N9_SCALE в ~/.config/n9-session.env (вход).
// Заголовок ночи — «Ночной цвет»: «Ночная цветовая схема» обрезается на плитке.
// Тема пишется в ~/.config/n9/theme (строка `dark = true` или `dark = false`). Шторка читает shell.look.dark.
// Ночной цвет — предпочтение night=1/0. Применить гамму может только n9-comp (заявка L9), здесь не выдумывать протокол.
// Не беспокоить — существующий Action::SetDnd (n9-notifyd DoNotDisturb).
use super::shade::{self, TileSpec};
use super::{Action, Shell, Tile};

pub(super) struct State {
    pub dark: bool,
    pub night: bool,
    /// Масштаб в 120-х долях (330 = 2.75).
    pub scale: u32,
}

impl Default for State {
    fn default() -> Self {
        Self { dark: false, night: false, scale: 330 }
    }
}

/// Ряд масштабов плитки, 120-е доли: крупно, средне, мелко.
const SCALES: [u32; 3] = [330, 270, 210];

fn scale_name(q: u32) -> String {
    match q {
        330 => "Крупно".into(),
        270 => "Средне".into(),
        210 => "Мелко".into(),
        _ => format!("{:.2}", q as f64 / 120.0),
    }
}

fn next_scale(q: u32) -> u32 {
    match SCALES.iter().position(|&s| s == q) {
        Some(i) => SCALES[(i + 1) % SCALES.len()],
        None => SCALES[0],
    }
}

/// `~/.config/n9/scale` («2.25»); нет файла или мусор — 2.75.
fn read_scale() -> u32 {
    crate::sys::read_pref("scale")
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && (1.0..=4.0).contains(v))
        .map(|v| (v * 120.0).round() as u32)
        .unwrap_or(330)
}

/// Строка N9_SCALE в файле окружения сессии: заменить или дописать, остальное не трогать.
fn with_scale_env(body: &str, value: &str) -> String {
    let mut out: Vec<String> = body.lines().filter(|l| !l.trim_start().starts_with("N9_SCALE=")).map(String::from).collect();
    out.push(format!("N9_SCALE={value}"));
    out.join("\n") + "\n"
}

fn save_scale(q: u32) {
    let v = format!("{:.2}", q as f64 / 120.0);
    let _ = crate::sys::write_pref("scale", &format!("{v}\n"));
    if cfg!(test) {
        return;
    }
    if let Some(h) = std::env::var_os("HOME") {
        let p = std::path::Path::new(&h).join(".config/n9-session.env");
        let body = std::fs::read_to_string(&p).unwrap_or_default();
        let _ = std::fs::write(&p, with_scale_env(&body, &v));
    }
}

fn on_off(on: bool) -> String {
    if on { "Вкл".into() } else { "Выкл".into() }
}

/// Ключ `dark`. «dark = false» — выкл, даже если в файле есть слово true.
fn theme_is_dark(body: &str) -> bool {
    let mut on = false;
    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else { continue };
        if k.trim() != "dark" {
            continue;
        }
        let v = v.split('#').next().unwrap_or("").trim();
        on = v == "true";
    }
    on
}

pub(super) fn tiles(shell: &Shell) -> Vec<TileSpec> {
    vec![
        shade::spec(8, Tile::Theme, "contrast", "Тёмный режим", on_off(shell.look.dark), shell.look.dark, true),
        shade::spec(
            9,
            Tile::Night,
            if shell.look.night { "redshift-status-on" } else { "redshift-status-off" },
            "Ночной цвет",
            on_off(shell.look.night),
            shell.look.night,
            true,
        ),
        shade::spec(
            10,
            Tile::Dnd,
            if shell.st.dnd { "notifications-disabled" } else { "notifications" },
            "Не беспокоить",
            on_off(shell.st.dnd),
            shell.st.dnd,
            true,
        ),
        shade::spec(18, Tile::Scale, "zoom-fit-best", "Масштаб", scale_name(shell.look.scale), shell.look.scale != 330, true),
    ]
}

pub(super) fn on_tap(shell: &mut Shell, id: Tile) -> bool {
    match id {
        Tile::Theme => {
            shell.look.dark = !shell.look.dark;
            let _ = crate::sys::write_pref("theme", if shell.look.dark { "dark = true\n" } else { "dark = false\n" });
            true
        }
        Tile::Night => {
            shell.look.night = !shell.look.night;
            let _ = crate::sys::write_pref("night", if shell.look.night { "1\n" } else { "0\n" });
            true
        }
        Tile::Scale => {
            let q = next_scale(shell.look.scale);
            shell.look.scale = q;
            save_scale(q);
            shell.actions.push(Action::CompOverview(super::tasks::CompCmd::SetScale(q)));
            true
        }
        Tile::Dnd => {
            shell.st.dnd = !shell.st.dnd;
            shell.dnd = shell.st.dnd;
            shell.actions.push(Action::SetDnd(shell.st.dnd));
            true
        }
        _ => false,
    }
}

/// true только если dark, night или dnd реально сменились.
/// Расхождение dnd копируется один раз: следующий poll без нового статуса — false.
pub(super) fn poll(shell: &mut Shell) -> bool {
    let dark = theme_is_dark(&crate::sys::read_pref("theme"));
    let night = crate::sys::pref_flag("night");
    let scale = read_scale();
    let mut changed = dark != shell.look.dark || night != shell.look.night || scale != shell.look.scale;
    shell.look.dark = dark;
    shell.look.night = night;
    shell.look.scale = scale;
    if shell.st.dnd != shell.dnd {
        shell.dnd = shell.st.dnd;
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::super::{Action, Shell, Tile};
    use super::{next_scale, on_tap, poll, scale_name, theme_is_dark, tiles, with_scale_env};

    #[test]
    fn scale_cycles_like_kde_and_env_line_replaced() {
        assert_eq!(next_scale(330), 270);
        assert_eq!(next_scale(270), 210);
        assert_eq!(next_scale(210), 330);
        assert_eq!(next_scale(300), 330, "чужое значение — к «крупно»");
        assert_eq!(scale_name(270), "Средне");
        assert_eq!(with_scale_env("A=1\nN9_SCALE=2.75\nB=2\n", "2.25"), "A=1\nB=2\nN9_SCALE=2.25\n");
        assert_eq!(with_scale_env("", "1.75"), "N9_SCALE=1.75\n");
    }

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
        L.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ставит свой N9_CONFIG_DIR и при выходе возвращает прежнее значение.
    struct PrefGuard {
        prev: Option<std::ffi::OsString>,
        dir: std::path::PathBuf,
        _hold: crate::sys::EnvTestGuard,
    }

    impl PrefGuard {
        fn enter(tag: &str) -> Self {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("n9-look-{}-{}-{}", tag, std::process::id(), n));
            let _ = std::fs::create_dir_all(&dir);
            let _hold = crate::sys::EnvTestGuard::acquire();
            let prev = std::env::var_os("N9_CONFIG_DIR");
            std::env::set_var("N9_CONFIG_DIR", &dir);
            Self { prev, dir, _hold }
        }
    }

    impl Drop for PrefGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var("N9_CONFIG_DIR", v),
                None => std::env::remove_var("N9_CONFIG_DIR"),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn shell() -> Shell {
        Shell::new(vec![], &crate::apps::Config::default())
    }

    /// Латинские слова статуса On/Off, не подстрока внутри другого слова.
    fn latin_on_off(s: &str) -> bool {
        s.split(|c: char| !c.is_ascii_alphabetic())
            .any(|w| w.eq_ignore_ascii_case("on") || w.eq_ignore_ascii_case("off"))
    }

    #[test]
    fn look_tile_titles_are_short_russian() {
        let mut s = shell();
        for _ in 0..2 {
            let t = tiles(&s);
            assert_eq!(t.iter().find(|x| x.id == Tile::Night).unwrap().title, "Ночной цвет");
            assert_eq!(t.iter().find(|x| x.id == Tile::Theme).unwrap().title, "Тёмный режим");
            assert_eq!(t.iter().find(|x| x.id == Tile::Dnd).unwrap().title, "Не беспокоить");
            assert!(t.iter().all(|x| {
                !x.title.contains("Недоступно")
                    && !x.sub.contains("Недоступно")
                    && !latin_on_off(&x.title)
                    && !latin_on_off(&x.sub)
            }));
            s.look.dark = true;
            s.look.night = true;
            s.st.dnd = true;
        }
    }

    #[test]
    fn dark_key_is_not_a_substring() {
        assert!(!theme_is_dark("dark = false"));
        assert!(!theme_is_dark("dark = false\n"));
        assert!(!theme_is_dark("dark=false\n"));
        assert!(!theme_is_dark("# true\ndark = false\n"));
        assert!(!theme_is_dark("note = true\ndark = false # true\n"));
        assert!(!theme_is_dark("dark = true\ndark = false\n"));
        assert!(!theme_is_dark("true\n"));
        assert!(!theme_is_dark(""));
        assert!(!theme_is_dark("darkness = true\n"));
        assert!(theme_is_dark("dark = true\n"));
        assert!(theme_is_dark("  dark = true  \n"));
        assert!(theme_is_dark("dark=true"));
        assert!(theme_is_dark("dark = false\ndark = true\n"));
    }

    #[test]
    fn theme_and_night_persist_in_pref() {
        let _lock = lock();
        let _g = PrefGuard::enter("persist");
        let mut s = shell();
        let ts = tiles(&s);
        assert_eq!(ts.iter().map(|t| t.ord).collect::<Vec<_>>(), [8, 9, 10, 18]);
        assert!(ts.iter().take(3).all(|t| t.sub == "Выкл" && !t.on));
        assert_eq!((ts[3].sub.as_str(), ts[3].on), ("Крупно", false));

        assert!(on_tap(&mut s, Tile::Theme));
        assert!(s.look.dark);
        assert_eq!(crate::sys::read_pref("theme"), "dark = true\n");
        assert!(theme_is_dark(&crate::sys::read_pref("theme")));

        assert!(on_tap(&mut s, Tile::Night));
        assert!(s.look.night && crate::sys::pref_flag("night"));
        assert_eq!(crate::sys::read_pref("night").trim(), "1");

        assert!(on_tap(&mut s, Tile::Dnd));
        assert!(s.st.dnd && s.dnd);
        assert!(matches!(s.take_actions().last(), Some(Action::SetDnd(true))));
        assert!(tiles(&s).iter().filter(|t| t.id != Tile::Scale).all(|t| t.sub == "Вкл" && t.on));

        assert!(on_tap(&mut s, Tile::Scale));
        assert_eq!(s.look.scale, 270);
        assert_eq!(crate::sys::read_pref("scale").trim(), "2.25");
        assert!(matches!(s.take_actions().last(), Some(Action::CompOverview(super::super::tasks::CompCmd::SetScale(270)))));
        assert!(!poll(&mut s), "масштаб из файла совпал с плиткой");

        assert!(on_tap(&mut s, Tile::Theme));
        assert!(!s.look.dark);
        assert_eq!(crate::sys::read_pref("theme"), "dark = false\n");
        s.look.dark = true;
        assert!(poll(&mut s));
        assert!(!s.look.dark);
        assert!(!poll(&mut s));

        assert!(on_tap(&mut s, Tile::Night));
        assert!(!s.look.night && !crate::sys::pref_flag("night"));
        assert_eq!(crate::sys::read_pref("night").trim(), "0");
        assert!(!poll(&mut s));
    }

    #[test]
    fn false_theme_with_true_word_stays_off() {
        let _lock = lock();
        let _g = PrefGuard::enter("false");
        assert!(crate::sys::write_pref("theme", "note = true\ndark = false # true\n"));
        let mut s = shell();
        s.look.dark = true;
        assert!(poll(&mut s));
        assert!(!s.look.dark);
        assert!(!poll(&mut s));
    }

    #[test]
    fn dnd_poll_settles_after_copy() {
        let _lock = lock();
        let _g = PrefGuard::enter("dnd");
        let mut s = shell();
        assert!(!poll(&mut s));
        s.st.dnd = true;
        assert!(poll(&mut s));
        assert!(s.dnd);
        assert!(!poll(&mut s));
        assert!(!poll(&mut s));
        s.st.dnd = false;
        assert!(poll(&mut s));
        assert!(!s.dnd);
        assert!(!poll(&mut s));
    }
}
