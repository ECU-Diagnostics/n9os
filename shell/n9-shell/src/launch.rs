// Запуск: анимация нажатия и решение «активировать окно / новый процесс».
use crate::apps::App;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct Anim {
    pub app: usize,
    pub cx: f32,
    pub cy: f32,
    pub start: Instant,
    pub dur: f32,
}

impl Anim {
    pub fn new(app: usize, cx: f32, cy: f32) -> Self {
        Anim { app, cx, cy, start: Instant::now(), dur: 0.22 }
    }
    pub fn t(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.start).as_secs_f32() / self.dur).clamp(0.0, 1.0)
    }
    pub fn done(&self, now: Instant) -> bool {
        self.t(now) >= 1.0
    }
    pub fn scale(&self, now: Instant) -> f32 {
        1.0 + 0.32 * crate::anim::ease(self.t(now))
    }
    pub fn alpha(&self, now: Instant) -> f32 {
        1.0 - crate::anim::ease(self.t(now)) * 0.8
    }
}

/// Уже запущенное окно этого .desktop (не скрытое). Повторный тап активирует его.
pub fn running(app: &App, tops: &[super::Top]) -> Option<usize> {
    tops.iter().position(|t| !t.hidden && same(app, t))
}

fn same(app: &App, top: &super::Top) -> bool {
    let id = app.id.to_lowercase();
    let aid = top.app_id.to_lowercase();
    if aid.is_empty() {
        return false;
    }
    if id == aid {
        return true;
    }
    // Хвост после точки, и только если он не короче 4. «fire» не есть «firefox».
    if (aid.len() >= 4 && id.ends_with(&format!(".{aid}"))) || (id.len() >= 4 && aid.ends_with(&format!(".{id}"))) {
        return true;
    }
    let bin = app.exec.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("").to_lowercase();
    !bin.is_empty() && bin == aid
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::parse_desktop;

    fn app(id: &str, exec: &str) -> App {
        parse_desktop(&format!("[Desktop Entry]\nType=Application\nName=X\nExec={exec}\n"), id).unwrap()
    }
    fn top(app_id: &str, hidden: bool) -> super::super::Top {
        super::super::Top { title: app_id.into(), app_id: app_id.into(), hidden, ..Default::default() }
    }

    #[test]
    fn matches_id_binary_and_ignores_hidden() {
        let a = app("firefox", "/usr/bin/firefox %u");
        assert_eq!(running(&a, &[top("other", false), top("firefox", false)]), Some(1));
        assert_eq!(running(&a, &[top("firefox", true)]), None);
        let k = app("org.kde.kalk", "/usr/bin/kalk");
        assert_eq!(running(&k, &[top("kalk", false)]), Some(0));
        assert_eq!(running(&k, &[top("org.kde.kalk", false)]), Some(0));
        assert!(running(&a, &[top("fire", false)]).is_none());
    }

    #[test]
    fn reversed_suffix_and_empty_app_id() {
        let k = app("kalk", "/usr/bin/kcalc");
        assert_eq!(running(&k, &[top("org.kde.kalk", false)]), Some(0));
        assert_eq!(running(&k, &[top("ORG.KDE.KALK", false)]), Some(0));
        assert!(running(&k, &[top("", false)]).is_none());
        let named = app("Firefox", "/usr/bin/other");
        assert_eq!(running(&named, &[top("", false), top("firefox", false)]), Some(1));
        assert!(running(&named, &[top("", false)]).is_none());
        let blank = app("", "");
        assert!(running(&blank, &[top("", false)]).is_none());
    }

    #[test]
    fn short_tail_not_suffix_basename_is_first_word() {
        assert!(running(&app("kde", "/usr/bin/other"), &[top("org.kde", false)]).is_none());
        assert!(running(&app("de", "/usr/bin/true"), &[top("org.kde", false)]).is_none());
        let bin = app("mozilla-firefox", "/usr/lib/firefox-esr/firefox --private");
        assert_eq!(running(&bin, &[top("firefox", false)]), Some(0));
        assert_eq!(running(&app("other", "/usr/bin/Firefox"), &[top("firefox", false)]), Some(0));
        assert!(running(&bin, &[top("fire", false)]).is_none());
        let wrap = app("wrapper", "env /usr/bin/firefox");
        assert!(running(&wrap, &[top("firefox", false)]).is_none());
        assert_eq!(running(&wrap, &[top("env", false)]), Some(0));
        let a = app("firefox", "/usr/bin/firefox");
        assert_eq!(running(&a, &[top("firefox", true), top("firefox", false)]), Some(1));
    }
}
