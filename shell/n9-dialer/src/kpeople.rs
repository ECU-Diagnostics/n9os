//! Контакты из хранилища KPeople vCard (Plasma Mobile / kpeoplevcard).
//! Только чтение: каталоги не создаём и ничего туда не пишем.
//! Формат снят с armroot: `KPeopleVCard.so` ищет `kpeoplevcard/` и `kpeoplevcard/own/`,
//! файлы `*.vcf` и `*.vcard`. Избранное — `CATEGORIES` (favorite/starred) и
//! `X-KADDRESSBOOK-X-FAVORITES` и `X-KDE-FAVORITE` (разбор свойства — в `store::parse_vcard`).
//! `Store::reload_contacts` сам зовёт `load_dirs(&default_dirs())` и `merge`.

use std::path::{Path, PathBuf};

use crate::store::{number_key, parse_vcard, Contact};

const MAX_DEPTH: usize = 4;

/// Каталоги KPeople. `N9_KPEOPLE_DIR` (один путь) заменяет стандартные — для тестов.
/// Иначе `$XDG_DATA_HOME/kpeoplevcard` и `…/own`, либо `$HOME/.local/share/kpeoplevcard`.
pub fn default_dirs() -> Vec<PathBuf> {
    #[cfg(test)]
    let _env_lock = EnvLock::acquire();
    if let Some(d) = std::env::var_os("N9_KPEOPLE_DIR") {
        if !d.is_empty() {
            return vec![PathBuf::from(d)];
        }
    }
    let base = data_home().join("kpeoplevcard");
    vec![base.clone(), base.join("own")]
}

/// Читает все vCard под каталогами. Нет каталога — пустой список, без ошибки.
/// Битый файл пропускается. Номера в лог не пишутся.
pub fn load_dirs(dirs: &[PathBuf]) -> Vec<Contact> {
    let mut out = Vec::new();
    for dir in dirs {
        walk(dir, &mut out, 0);
    }
    out
}

/// Склеивает локальные `contacts/*.vcf` и KPeople.
/// Один и тот же номер (последние 9 цифр, иначе `normalize_number`) — одна карточка:
/// непустое имя локальной важнее, избранное если хотя бы у одной.
/// Порядок: сначала локальные, затем только из KDE, по имени.
pub fn merge(local: Vec<Contact>, kde: Vec<Contact>) -> Vec<Contact> {
    let mut out: Vec<Contact> = Vec::with_capacity(local.len() + kde.len());
    for c in local {
        push_merged(&mut out, c);
    }
    for c in kde {
        push_merged(&mut out, c);
    }
    out
}

fn push_merged(out: &mut Vec<Contact>, c: Contact) {
    let key = number_key(&c.number);
    if key.is_empty() {
        return;
    }
    if let Some(have) = out.iter_mut().find(|h| number_key(&h.number) == key) {
        if have.name.trim().is_empty() && !c.name.trim().is_empty() {
            have.name = c.name;
        }
        have.favorite |= c.favorite;
        return;
    }
    out.push(c);
}

fn data_home() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    if let Some(h) = std::env::var_os("HOME") {
        return PathBuf::from(h).join(".local").join("share");
    }
    PathBuf::from(".local").join("share")
}

fn is_vcard(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("vcf") || e.eq_ignore_ascii_case("vcard"))
}

fn walk(dir: &Path, out: &mut Vec<Contact>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files = Vec::new();
    let mut subs = Vec::new();
    for ent in rd.flatten() {
        let path = ent.path();
        if path.is_dir() {
            subs.push(path);
        } else if path.is_file() && is_vcard(&path) {
            files.push(path);
        }
    }
    files.sort();
    subs.sort();
    for path in files {
        match std::fs::read_to_string(&path) {
            Ok(text) => out.extend(parse_vcard(&text)),
            Err(_) => eprintln!("n9-dialer: не прочитал vCard KPeople"),
        }
    }
    for sub in subs {
        walk(&sub, out, depth + 1);
    }
}

/// Тесты, которые меняют `N9_KPEOPLE_DIR`, держат этот замок: переменная одна на процесс.
#[cfg(test)]
static KPEOPLE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
thread_local! {
    static ENV_LOCK_HELD: std::cell::Cell<bool> = std::cell::Cell::new(false);
}

/// Замок на чтение/запись `N9_KPEOPLE_DIR`. Повтор с того же потока не блокируется:
/// `default_dirs` берёт его снова, пока тест держит внешний.
#[cfg(test)]
pub(crate) struct EnvLock {
    guard: Option<std::sync::MutexGuard<'static, ()>>,
}

#[cfg(test)]
impl EnvLock {
    pub(crate) fn acquire() -> Self {
        ENV_LOCK_HELD.with(|held| {
            if held.get() {
                Self { guard: None }
            } else {
                let guard = KPEOPLE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                held.set(true);
                Self { guard: Some(guard) }
            }
        })
    }
}

#[cfg(test)]
impl Drop for EnvLock {
    fn drop(&mut self) {
        if self.guard.is_some() {
            ENV_LOCK_HELD.with(|held| held.set(false));
            self.guard.take();
        }
    }
}

/// Ставит `N9_KPEOPLE_DIR` и возвращает прежнее значение при Drop (в том числе при панике).
#[cfg(test)]
pub(crate) struct KpeopleEnv {
    prev: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl KpeopleEnv {
    pub(crate) fn set(dir: &Path) -> Self {
        let prev = std::env::var_os("N9_KPEOPLE_DIR");
        unsafe {
            std::env::set_var("N9_KPEOPLE_DIR", dir);
        }
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for KpeopleEnv {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => unsafe { std::env::set_var("N9_KPEOPLE_DIR", v) },
            None => unsafe { std::env::remove_var("N9_KPEOPLE_DIR") },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("n9-kpeople-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("own")).unwrap();
        Scratch(dir)
    }

    #[test]
    fn reads_vcf_and_vcard_including_own() {
        let dir = scratch("read");
        std::fs::write(
            dir.0.join("a.vcf"),
            "BEGIN:VCARD\nVERSION:3.0\nFN:Айгерим\nTEL:+996555010203\nCATEGORIES:Favorite\nEND:VCARD\n",
        )
        .unwrap();
        std::fs::write(
            dir.0.join("own").join("me.vcard"),
            "BEGIN:VCARD\nVERSION:3.0\nN:Нурлан;;;;\nTEL;TYPE=CELL:+996555010204\nEND:VCARD\n",
        )
        .unwrap();
        std::fs::write(dir.0.join("note.txt"), "не карточка").unwrap();
        let cs = load_dirs(&[dir.0.clone()]);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].name, "Айгерим");
        assert!(cs[0].favorite);
        assert_eq!(cs[1].name, "Нурлан");
        assert!(!cs[1].favorite);
    }

    #[test]
    fn missing_dir_is_empty() {
        let dir = std::env::temp_dir().join(format!("n9-kpeople-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_dirs(&[dir]).is_empty());
    }

    #[test]
    fn merge_dedupes_and_keeps_local_name() {
        let local = vec![Contact {
            name: "Мама".into(),
            number: "+996 555 010 100".into(),
            favorite: false,
        }];
        let kde = vec![
            Contact {
                name: "Другое".into(),
                number: "996555010100".into(),
                favorite: true,
            },
            Contact {
                name: "Справочная".into(),
                number: "+996555019900".into(),
                favorite: false,
            },
        ];
        let m = merge(local, kde);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].name, "Мама");
        assert!(m[0].favorite);
        assert_eq!(m[1].name, "Справочная");
    }

    #[test]
    fn env_dir_overrides_home() {
        let dir = scratch("env");
        let _lock = super::EnvLock::acquire();
        let _env = super::KpeopleEnv::set(&dir.0);
        let dirs = default_dirs();
        assert_eq!(dirs, vec![dir.0.clone()]);
    }
}
