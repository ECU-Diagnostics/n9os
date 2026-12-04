//! Счётчики запусков: `~/.local/state/n9os/appd-usage` строками `<число>\t<id>`.
use crate::policy::id_matches;
use std::path::PathBuf;

#[derive(Debug, Default)]
pub struct Usage {
    pub items: Vec<(String, u64)>,
    path: Option<PathBuf>,
    dirty: bool,
}

impl Usage {
    pub fn parse(s: &str) -> Vec<(String, u64)> {
        s.lines()
            .filter_map(|l| {
                let (n, id) = l.split_once('\t')?;
                Some((id.trim().to_string(), n.trim().parse().ok()?))
            })
            .filter(|(id, _)| !id.is_empty())
            .collect()
    }

    pub fn load() -> Usage {
        let path = crate::config::state_dir().map(|d| d.join("appd-usage"));
        let items = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).map(|s| Self::parse(&s)).unwrap_or_default();
        let mut u = Usage { items, path, dirty: false };
        u.sort();
        u
    }

    fn sort(&mut self) {
        self.items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }

    pub fn bump(&mut self, id: &str) {
        match self.items.iter_mut().find(|(i, _)| id_matches(i, id)) {
            Some(e) => e.1 += 1,
            None => self.items.push((id.to_string(), 1)),
        }
        // Не даём файлу расти бесконечно.
        self.sort();
        self.items.truncate(64);
        self.dirty = true;
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let Some(p) = &self.path else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let s: String = self.items.iter().map(|(id, n)| format!("{n}\t{id}\n")).collect();
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bump_and_order() {
        let mut u = Usage { items: Usage::parse("3\tfirefox\n5\torg.kde.kalk\nbad\n"), ..Default::default() };
        u.sort();
        assert_eq!(u.items[0].0, "org.kde.kalk");
        u.bump("firefox");
        u.bump("firefox");
        u.bump("firefox");
        assert_eq!(u.items[0], ("firefox".to_string(), 6));
        u.bump("kalk");
        assert_eq!(u.items[1], ("org.kde.kalk".to_string(), 6), "тот же id в другой форме");
        u.bump("new");
        assert_eq!(u.items.len(), 3);
    }
}
