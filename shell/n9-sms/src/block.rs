//! Чёрный список номеров. Тот же файл, что у звонилки. Каталог при чтении не создаётся.
//! Файл: `N9_BLOCK_PATH`, иначе `$XDG_DATA_HOME/n9/blocklist.txt`,
//! иначе `$HOME/.local/share/n9/blocklist.txt`.
//! Одна строка — цифровой ключ (только ASCII-цифры). Пустые строки и `#` в начале пропускаются.
//! Совпадение: последние 9 цифр, если у обоих не меньше 9; иначе все цифры.

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const TAG: &str = "n9-sms";

/// Номер уже в списке. Нет файла или в номере нет цифр — не заблокирован.
/// Каталог не создаётся.
pub fn is_blocked(number: &str) -> bool {
    let key = digit_key(number);
    if key.is_empty() {
        return false;
    }
    let Some(path) = block_path() else {
        return false;
    };
    read_keys(&path).iter().any(|line| numbers_match(line, &key))
}

/// Добавить номер. Повтор (в том числе другой записью того же хвоста) — `Ok`.
/// Пустой ввод и строка без цифр — ошибка; сам номер в текст не подставляется.
/// Каталог создаётся только при записи.
pub fn block(number: &str) -> Result<(), String> {
    let key = digit_key(number);
    if key.is_empty() {
        return Err("в номере нет цифр".into());
    }
    let Some(path) = block_path() else {
        return Err("нет пути к чёрному списку".into());
    };
    let mut keys = read_keys(&path);
    if keys.iter().any(|line| numbers_match(line, &key)) {
        return Ok(());
    }
    keys.push(key);
    write_keys(&path, &keys)
}

/// Снять номер по тем же правилам, что и поиск. Нет в списке — `Ok`.
/// Файла нет — каталог не создаётся.
pub fn unblock(number: &str) -> Result<(), String> {
    let key = digit_key(number);
    if key.is_empty() {
        return Ok(());
    }
    let Some(path) = block_path() else {
        return Ok(());
    };
    let mut keys = read_keys(&path);
    let before = keys.len();
    keys.retain(|line| !numbers_match(line, &key));
    if keys.len() == before {
        return Ok(());
    }
    write_keys(&path, &keys)
}

/// Ключи в порядке файла. Комментарии `#` и пустые строки не входят.
pub fn list() -> Vec<String> {
    let Some(path) = block_path() else {
        return Vec::new();
    };
    read_keys(&path)
}

/// Ключ файла: только ASCII-цифры, без «+» и пробелов.
fn digit_key(number: &str) -> String {
    number.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Последние 9 цифр, если у обоих не меньше 9; иначе строка целиком.
/// Без цифр не совпадает ни с чем.
fn numbers_match(stored: &str, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    let have = digit_key(stored);
    if have.is_empty() {
        return false;
    }
    if have.len() >= 9 && query.len() >= 9 {
        &have[have.len() - 9..] == &query[query.len() - 9..]
    } else {
        have == query
    }
}

/// `N9_BLOCK_PATH`, иначе `$XDG_DATA_HOME/n9/blocklist.txt`, иначе домашний каталог.
fn block_path() -> Option<PathBuf> {
    if let Some(p) = env_nonempty("N9_BLOCK_PATH") {
        return Some(PathBuf::from(p));
    }
    if let Some(xdg) = env_nonempty("XDG_DATA_HOME") {
        return Some(PathBuf::from(xdg).join("n9").join("blocklist.txt"));
    }
    let home = env_nonempty("HOME")?;
    Some(PathBuf::from(home).join(".local/share/n9/blocklist.txt"))
}

fn env_nonempty(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

/// Нет файла — пустой список, без ошибки и без stderr.
/// Битые байты — пустой список и одна строка в stderr, без номера.
fn read_keys(path: &Path) -> Vec<String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(_) => {
            eprintln!("{TAG}: чёрный список не прочитан");
            return Vec::new();
        }
    };
    match String::from_utf8(bytes) {
        Ok(text) => parse_keys(&text),
        Err(_) => {
            eprintln!("{TAG}: чёрный список повреждён, показываю пустой");
            Vec::new()
        }
    }
}

fn parse_keys(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        out.push(line.to_string());
    }
    out
}

/// Каталог создаётся здесь. Запись во временный файл того же каталога, затем `rename`.
fn write_keys(path: &Path, keys: &[String]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() && std::fs::create_dir_all(dir).is_err() {
            return Err("не записал чёрный список".into());
        }
    }
    let tmp = tmp_path(path);
    let body = if keys.is_empty() {
        String::new()
    } else {
        let mut s = keys.join("\n");
        s.push('\n');
        s
    };
    if std::fs::write(&tmp, body.as_bytes()).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err("не записал чёрный список".into());
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err("не записал чёрный список".into());
    }
    Ok(())
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or(OsStr::new("blocklist.txt")));
    name.push(".");
    name.push(std::process::id().to_string());
    name.push(".tmp");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;

    /// `N9_BLOCK_PATH` только на время теста. Каталог заранее не создаём.
    struct Guard {
        dir: PathBuf,
        prev: Option<OsString>,
    }

    impl Guard {
        fn open() -> Self {
            let dir = std::env::temp_dir().join(format!("n9-block-{TAG}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let prev = std::env::var_os("N9_BLOCK_PATH");
            std::env::set_var("N9_BLOCK_PATH", dir.join("blocklist.txt"));
            Self { dir, prev }
        }

        fn file(&self) -> PathBuf {
            self.dir.join("blocklist.txt")
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var("N9_BLOCK_PATH", v),
                None => std::env::remove_var("N9_BLOCK_PATH"),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn blocklist_rules() {
        let g = Guard::open();
        assert!(!is_blocked("+996 555 010 203"));
        assert!(list().is_empty());
        assert!(unblock("").is_ok());
        assert!(unblock("0555010203").is_ok());
        assert!(!g.dir.exists(), "каталог появился при чтении");
        assert!(!g.file().exists());

        let err = block("").unwrap_err();
        assert_eq!(err, "в номере нет цифр");
        assert!(!err.chars().any(|c| c.is_ascii_digit()));
        let err = block("MegaCom").unwrap_err();
        assert_eq!(err, "в номере нет цифр");
        assert!(!err.contains("MegaCom"));
        assert_eq!(block("++ --").unwrap_err(), "в номере нет цифр");
        assert!(!g.dir.exists(), "ошибка block создала каталог");

        block("+996 555 010 203").unwrap();
        assert!(g.dir.is_dir());
        assert_eq!(std::fs::read_to_string(g.file()).unwrap(), "996555010203\n");
        assert!(is_blocked("+996 555 010 203"));
        assert!(is_blocked("0555010203"));
        assert!(!is_blocked("0555010204"));
        assert!(!is_blocked("+996 555 010 204"));
        assert!(!is_blocked("112"));
        block("+996 555 010 203").unwrap();
        block("0555010203").unwrap();
        assert_eq!(list(), vec!["996555010203".to_string()]);

        block("112").unwrap();
        assert!(is_blocked("112"));
        assert!(!is_blocked("0112"));
        assert!(!is_blocked("1120"));
        assert!(!is_blocked("911"));
        assert!(!is_blocked("+996555000112"));
        assert!(is_blocked("0555010203"));
        assert_eq!(list(), vec!["996555010203".to_string(), "112".to_string()]);
        assert_eq!(std::fs::read_to_string(g.file()).unwrap(), "996555010203\n112\n");

        unblock("112").unwrap();
        assert!(!is_blocked("112"));
        unblock("112").unwrap();
        assert!(is_blocked("+996 555 010 203"));
        unblock("0555010203").unwrap();
        assert!(!is_blocked("+996 555 010 203"));
        assert!(!is_blocked("0555010203"));
        unblock("+996 555 010 203").unwrap();
        assert!(list().is_empty());

        std::fs::write(g.file(), "# +996 555 010 203\n#112\n\n").unwrap();
        assert!(!is_blocked("+996 555 010 203"));
        assert!(!is_blocked("112"));
        assert!(list().is_empty());
        std::fs::write(g.file(), "# шапка\n996555010203\n#112\n\n112\n").unwrap();
        assert_eq!(list(), vec!["996555010203".to_string(), "112".to_string()]);
        assert!(is_blocked("0555010203"));
        assert!(is_blocked("112"));
        assert!(list().iter().all(|k| !k.starts_with('#')));

        std::fs::write(g.file(), [0xff, 0xfe, 0xfd]).unwrap();
        assert!(!is_blocked("112"));
        assert!(list().is_empty());
        block("112").unwrap();
        assert!(is_blocked("112"));

        let rd = std::fs::read_dir(&g.dir).unwrap();
        for ent in rd.flatten() {
            let name = ent.file_name();
            assert!(!name.to_string_lossy().contains(".tmp"), "{}", name.to_string_lossy());
        }
    }
}
