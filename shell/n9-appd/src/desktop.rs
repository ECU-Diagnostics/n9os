//! Поиск Exec в .desktop по id (для предзапуска и Launch).
use crate::policy::id_matches;
use std::path::PathBuf;

fn dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        Some(d) => v.push(PathBuf::from(d).join("applications")),
        None => v.extend(home.map(|h| h.join(".local/share/applications"))),
    }
    let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("applications")));
    v
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub exec: String,
}

/// Exec из группы `[Desktop Entry]` без полевых кодов (`%f`, `%U`…); Terminal/Hidden — не годится.
pub fn parse(id: &str, text: &str) -> Option<Entry> {
    let mut in_main = false;
    let mut exec = None;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            in_main = l == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            match (k.trim(), v.trim()) {
                ("Exec", v) => exec = Some(v.to_string()),
                ("Terminal", "true") | ("Hidden", "true") => return None,
                _ => {}
            }
        }
    }
    let exec = strip_codes(&exec?);
    (!exec.is_empty()).then(|| Entry { id: id.to_string(), exec })
}

pub fn strip_codes(exec: &str) -> String {
    exec.split_whitespace()
        .filter(|w| !(w.len() == 2 && w.starts_with('%')))
        .map(|w| w.replace("%%", "%"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Первый (по приоритету каталогов) .desktop, чьё имя совпадает с `id`.
pub fn find(id: &str) -> Option<Entry> {
    for d in dirs() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".desktop")).collect();
        names.sort();
        // Сначала точное совпадение, потом «похожее».
        let exact = names.iter().find(|n| n.strip_suffix(".desktop") == Some(id));
        let pick = exact.or_else(|| names.iter().find(|n| id_matches(n, id)));
        if let Some(n) = pick {
            if let Some(e) = std::fs::read_to_string(d.join(n)).ok().and_then(|t| parse(n.trim_end_matches(".desktop"), &t)) {
                return Some(e);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_exec() {
        let t = "[Desktop Entry]\nName=Kalk\nExec=kalk %U --x\nTerminal=false\n[Desktop Action new]\nExec=other\n";
        assert_eq!(parse("org.kde.kalk", t), Some(Entry { id: "org.kde.kalk".into(), exec: "kalk --x".into() }));
        assert_eq!(parse("t", "[Desktop Entry]\nExec=htop\nTerminal=true\n"), None);
        assert_eq!(parse("t", "[Desktop Entry]\nName=x\n"), None);
        assert_eq!(strip_codes("a 100%% %f"), "a 100%");
    }
}
