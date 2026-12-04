//! Контакты из vCard и журнал звонков. На диск пишется только calls.json этого каталога.
//! Каталоги KPeople не создаём и ничего туда не пишем.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contact {
    pub name: String,
    /// Как в файле, но пробелы уже убраны `normalize_number` при разборе.
    pub number: String,
    pub favorite: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallDir {
    In,
    Out,
    Missed,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LogEntry {
    pub number: String,
    pub name: String,
    pub dir: CallDir,
    pub ts_ms: i64,
    pub duration_s: u32,
}

pub struct Store {
    pub dir: PathBuf,
    pub contacts: Vec<Contact>,
    /// Новые записи сверху.
    pub log: Vec<LogEntry>,
}

const MAX_LOG: usize = 500;

impl Store {
    /// Каталог: `N9_DATA_DIR`, иначе `$HOME/.local/share/n9`. Создаёт каталог, если может.
    /// Читает `calls.json` (битый файл — пустой журнал, без паники) и контакты
    /// (`contacts/*.vcf`, затем KPeople — только чтение).
    pub fn open() -> Self {
        Self::open_at(&data_dir())
    }

    pub fn open_at(dir: &Path) -> Self {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("n9-dialer: не создал каталог данных: {e}");
        }
        let mut store = Self {
            dir: dir.to_path_buf(),
            contacts: Vec::new(),
            log: read_log(&dir.join("calls.json")),
        };
        store.reload_contacts();
        store
    }

    /// Локальные `contacts/*.vcf`, затем `kpeople::load_dirs` + `kpeople::merge`.
    /// Нет каталога — пустой список с этой стороны, без создания KPeople. Журнал не трогает.
    pub fn reload_contacts(&mut self) {
        let mut contacts = Vec::new();
        let dir = self.dir.join("contacts");
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut paths = Vec::new();
            for ent in rd.flatten() {
                let path = ent.path();
                let vcf = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("vcf"));
                if vcf && path.is_file() {
                    paths.push(path);
                }
            }
            paths.sort();
            for path in paths {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    eprintln!("n9-dialer: не прочитал vCard");
                    continue;
                };
                contacts.extend(parse_vcard(&text));
            }
        }
        let kde = crate::kpeople::load_dirs(&crate::kpeople::default_dirs());
        self.contacts = crate::kpeople::merge(contacts, kde);
    }

    /// Имя контакта или пустая строка.
    /// Совпадение: номера равны целиком, либо у обоих не меньше 9 цифр и последние 9 равны.
    pub fn lookup(&self, number: &str) -> String {
        let want = normalize_number(number);
        if want.is_empty() {
            return String::new();
        }
        for c in &self.contacts {
            if normalize_number(&c.number) == want {
                return c.name.clone();
            }
        }
        let want_d = digits_only(&want);
        if want_d.len() < 9 {
            return String::new();
        }
        let tail = &want_d[want_d.len() - 9..];
        for c in &self.contacts {
            let have = digits_only(&c.number);
            if have.len() >= 9 && &have[have.len() - 9..] == tail {
                return c.name.clone();
            }
        }
        String::new()
    }

    /// Вставляет в начало, обрезает до 500, пишет `calls.json`.
    /// Ошибку записи печатает без номера; в память запись попадает в любом случае.
    pub fn push_call(&mut self, e: LogEntry) {
        // Журнал пишут два процесса (демон --daemon и окно n9-callui/n9-dialer). Перед вставкой
        // перечитать файл, иначе устаревшая копия в памяти затрёт чужие записи.
        let disk = self.dir.join("calls.json");
        if !self.dir.as_os_str().is_empty() && disk.is_file() {
            self.log = read_log(&disk);
        }
        self.log.insert(0, e);
        if self.log.len() > MAX_LOG {
            self.log.truncate(MAX_LOG);
        }
        if self.dir.as_os_str().is_empty() {
            eprintln!("n9-dialer: не записал журнал: нет каталога");
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&self.dir) {
            eprintln!("n9-dialer: не записал журнал: {e}");
            return;
        }
        if let Err(err) = write_log(&self.dir.join("calls.json"), &self.log) {
            eprintln!("n9-dialer: не записал журнал: {err}");
        }
    }

    pub fn favorites(&self) -> Vec<&Contact> {
        self.contacts.iter().filter(|c| c.favorite).collect()
    }

    /// Не пишет на диск. Вымышленные данные для кадров.
    pub fn demo() -> Self {
        const T0: i64 = 1_760_000_000_000;
        Self {
            dir: PathBuf::new(),
            contacts: vec![
                Contact { name: "Айгерим".into(), number: "+996555010203".into(), favorite: true },
                Contact { name: "Нурлан".into(), number: "+996555010204".into(), favorite: true },
                Contact { name: "Мама".into(), number: "+996555010100".into(), favorite: true },
                Contact { name: "Справочная".into(), number: "+996555019900".into(), favorite: false },
            ],
            log: vec![
                LogEntry {
                    number: "+996555010203".into(),
                    name: "Айгерим".into(),
                    dir: CallDir::Missed,
                    ts_ms: T0,
                    duration_s: 0,
                },
                LogEntry {
                    number: "+996555010204".into(),
                    name: "Нурлан".into(),
                    dir: CallDir::Out,
                    ts_ms: T0 - 3_600_000,
                    duration_s: 84,
                },
                LogEntry {
                    number: "+996555010100".into(),
                    name: "Мама".into(),
                    dir: CallDir::In,
                    ts_ms: T0 - 7_200_000,
                    duration_s: 40,
                },
                LogEntry {
                    number: "+996555010299".into(),
                    name: "Спам".into(),
                    dir: CallDir::Blocked,
                    ts_ms: T0 - 10_800_000,
                    duration_s: 0,
                },
            ],
        }
    }
}

fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("N9_DATA_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".local/share/n9"),
        _ => PathBuf::from(".local/share/n9"),
    }
}

fn read_log(path: &Path) -> Vec<LogEntry> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    match serde_json::from_slice::<Vec<LogEntry>>(&bytes) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("n9-dialer: журнал повреждён, показываю пустой");
            Vec::new()
        }
    }
}

fn write_log(path: &Path, log: &[LogEntry]) -> std::io::Result<()> {
    let mut data = serde_json::to_vec_pretty(log).map_err(std::io::Error::other)?;
    data.push(b'\n');
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &data)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Несколько карточек `BEGIN:VCARD`…`END:VCARD`. Строка с пробелом в начале — продолжение предыдущей.
/// Из `TEL` берётся первый; если в параметрах есть `CELL` или `VOICE` — он. `ADR` и `EMAIL` не номера.
pub fn parse_vcard(text: &str) -> Vec<Contact> {
    let mut out = Vec::new();
    let mut card: Option<Card> = None;
    for line in logical_lines(text) {
        let Some((name, params, value)) = split_prop(&line) else { continue };
        match name.as_str() {
            "BEGIN" if value.eq_ignore_ascii_case("VCARD") => {
                card = Some(Card::default());
            }
            "END" if value.eq_ignore_ascii_case("VCARD") => {
                if let Some(done) = card.take() {
                    if let Some(contact) = done.finish() {
                        out.push(contact);
                    }
                }
            }
            _ => {
                if let Some(card) = card.as_mut() {
                    card.push(&name, &params, &value);
                }
            }
        }
    }
    out
}

#[derive(Default)]
struct Card {
    fn_name: Option<String>,
    n_name: Option<String>,
    tel: Option<String>,
    /// Уже выбрали TEL с CELL или VOICE — следующий такой не подменяет.
    tel_pref: bool,
    favorite: bool,
}

impl Card {
    fn push(&mut self, name: &str, params: &str, value: &str) {
        match name {
            "FN" => {
                if self.fn_name.is_none() {
                    let v = value.trim();
                    if !v.is_empty() {
                        self.fn_name = Some(v.to_string());
                    }
                }
            }
            "N" => {
                if self.n_name.is_none() {
                    let v = name_from_n(value);
                    if !v.is_empty() {
                        self.n_name = Some(v);
                    }
                }
            }
            "TEL" => {
                let number = normalize_number(value);
                let pref = tel_preferred(params) && !number.is_empty();
                if self.tel.is_none() {
                    self.tel = Some(number);
                    self.tel_pref = pref;
                } else if pref && !self.tel_pref {
                    self.tel = Some(number);
                    self.tel_pref = true;
                }
            }
            "CATEGORIES" => {
                if categories_favorite(value) {
                    self.favorite = true;
                }
            }
            "X-N9-FAVORITE" => {
                if value.trim().eq_ignore_ascii_case("true") {
                    self.favorite = true;
                }
            }
            "X-KADDRESSBOOK-X-FAVORITES" | "X-KDE-FAVORITE" => {
                if fav_yes(value) {
                    self.favorite = true;
                }
            }
            _ => {}
        }
    }

    fn finish(self) -> Option<Contact> {
        let number = self.tel.filter(|n| !n.is_empty())?;
        let name = self
            .fn_name
            .filter(|s| !s.is_empty())
            .or(self.n_name.filter(|s| !s.is_empty()))
            .unwrap_or_default();
        Some(Contact { name, number, favorite: self.favorite })
    }
}

fn name_from_n(value: &str) -> String {
    value.split(';').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

fn categories_favorite(value: &str) -> bool {
    let v = value.to_ascii_lowercase();
    v.contains("favorite") || v.contains("starred")
}

/// `X-KADDRESSBOOK-X-FAVORITES` / `X-KDE-FAVORITE`: true, 1 или yes, без учёта регистра.
fn fav_yes(value: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    v == "true" || v == "1" || v == "yes"
}

/// В параметрах TEL есть тип CELL или VOICE (`TYPE=CELL`, `TYPE=CELL,VOICE`, vCard 2.1 `TEL;CELL:`).
fn tel_preferred(params: &str) -> bool {
    for raw in params.split(';') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let value = match raw.split_once('=') {
            Some((_, v)) => v.trim(),
            None => raw,
        };
        for part in value.split(',') {
            let part = part.trim().trim_matches('"');
            if part.eq_ignore_ascii_case("cell") || part.eq_ignore_ascii_case("voice") {
                return true;
            }
        }
    }
    false
}

/// Склейка строк, продолженных пробелом или табом (RFC 6350).
fn logical_lines(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.trim_end_matches('\r');
        if raw.starts_with(' ') || raw.starts_with('\t') {
            let add = &raw[1..];
            if let Some(prev) = out.last_mut() {
                prev.push_str(add);
            } else {
                let t = add.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
            }
        } else {
            let t = raw.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
    }
    out
}

/// Имя свойства (без группы и параметров), строка параметров и значение после последнего двоеточия.
fn split_prop(line: &str) -> Option<(String, String, String)> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let colon = line.rfind(':')?;
    let left = &line[..colon];
    let value = line[colon + 1..].trim().to_string();
    let mut parts = left.split(';');
    let head = parts.next().unwrap_or("").trim();
    let params = parts.collect::<Vec<_>>().join(";");
    let bare = head.rsplit('.').next().unwrap_or(head).trim();
    if bare.is_empty() {
        return None;
    }
    Some((bare.to_ascii_uppercase(), params, value))
}

/// Ведущий «+» и цифры. Плюс в середине и прочие знаки отбрасываются.
/// Ключ склейки контактов: последние 9 цифр, иначе `normalize_number`.
pub(crate) fn number_key(s: &str) -> String {
    let d: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() >= 9 {
        return d[d.len() - 9..].to_string();
    }
    normalize_number(s)
}

pub fn normalize_number(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_digit() {
            out.push(c);
        } else if c == '+' && out.is_empty() {
            out.push('+');
        }
    }
    out
}

/// Номер для показа: `+996 555 010 203` (КР: `+996…`, `996…` и местный `0…`); прочее — как есть.
pub fn format_number(s: &str) -> String {
    let d = digits_only(s);
    let local = if d.len() == 12 && d.starts_with("996") {
        &d[3..]
    } else if d.len() == 10 && d.starts_with('0') {
        &d[1..]
    } else {
        return s.to_string();
    };
    format!("+996 {} {} {}", &local[0..3], &local[3..6], &local[6..9])
}

fn digits_only(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Локальное время «ДД.ММ ЧЧ:ММ».
pub fn format_when(ts_ms: i64) -> String {
    let secs = ts_ms.div_euclid(1000);
    // localtime_r пишет в наш буфер и не хранит указатель после возврата.
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return "--".into();
    }
    format!("{:02}.{:02} {:02}:{:02}", tm.tm_mday, tm.tm_mon + 1, tm.tm_hour, tm.tm_min)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("n9-dialer-{label}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            Self(p)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn push_call_keeps_entries_of_other_process() {
        let d = Scratch::new("two-writers");
        let mut daemon = Store::open_at(&d.0);
        let mut ui = Store::open_at(&d.0);
        let e = |n: &str| LogEntry { number: n.into(), name: String::new(), dir: CallDir::Out, ts_ms: 1, duration_s: 0 };
        ui.push_call(e("0555000001"));
        daemon.push_call(e("0555000002"));
        let again = Store::open_at(&d.0);
        let nums: Vec<&str> = again.log.iter().map(|x| x.number.as_str()).collect();
        assert_eq!(nums, vec!["0555000002", "0555000001"]);
    }

    #[test]
    fn parse_vcard_fn_tel_and_favorite() {
        let text = "\
BEGIN:VCARD
VERSION:3.0
FN:Айгерим
N:Нурлан;;;;
TEL;TYPE=CELL:+996555010203
CATEGORIES:favorite
END:VCARD
BEGIN:VCARD
FN:Справочная
TEL:+996555019900
END:VCARD
";
        let cs = parse_vcard(text);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].name, "Айгерим");
        assert_eq!(cs[0].number, "+996555010203");
        assert!(cs[0].favorite);
        assert_eq!(cs[1].name, "Справочная");
        assert!(!cs[1].favorite);
    }

    #[test]
    fn parse_vcard_unfold_n_and_skip_without_tel() {
        let text = "\
BEGIN:VCARD
FN:Нурлан
TEL;TYPE=CELL:
 +996555010204
CATEGORIES:Friends,Starred
END:VCARD
BEGIN:VCARD
FN:Справочная
END:VCARD
BEGIN:VCARD
N:;Мама;;;
TEL:+996 555 01 01 00
X-N9-FAVORITE:true
END:VCARD
";
        let cs = parse_vcard(text);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].name, "Нурлан");
        assert_eq!(cs[0].number, "+996555010204");
        assert!(cs[0].favorite);
        assert_eq!(cs[1].name, "Мама");
        assert_eq!(cs[1].number, "+996555010100");
        assert!(cs[1].favorite);
        assert!(parse_vcard("не карточка").is_empty());
    }

    #[test]
    fn parse_vcard_prefers_cell_or_voice_and_kde_favorite() {
        let text = "\
BEGIN:VCARD
FN:Айгерим
EMAIL;TYPE=CELL:a@example.test
ADR:;;+996555019900;;;;
TEL;type=home:+996555000001
TEL;type=cell:+996555010203
X-KADDRESSBOOK-X-FAVORITES:Yes
END:VCARD
BEGIN:VCARD
FN:Нурлан
TEL:+996555010204
TEL;TYPE=HOME:+996555000002
X-KDE-FAVORITE:false
END:VCARD
BEGIN:VCARD
FN:Мама
TEL;TYPE=HOME:+996555000003
TEL;type=voice:+996555010100
X-KDE-FAVORITE:1
END:VCARD
BEGIN:VCARD
FN:Справочная
X-KADDRESSBOOK-X-FAVORITES:no
TEL;TYPE=CELL:+996555019900
END:VCARD
";
        let cs = parse_vcard(text);
        assert_eq!(cs.len(), 4);
        assert_eq!(cs[0].name, "Айгерим");
        assert_eq!(cs[0].number, "+996555010203");
        assert!(cs[0].favorite);
        assert_eq!(cs[1].name, "Нурлан");
        assert_eq!(cs[1].number, "+996555010204");
        assert!(!cs[1].favorite);
        assert_eq!(cs[2].name, "Мама");
        assert_eq!(cs[2].number, "+996555010100");
        assert!(cs[2].favorite);
        assert_eq!(cs[3].number, "+996555019900");
        assert!(!cs[3].favorite);
    }

    #[test]
    fn normalize_keeps_plus_and_digits() {
        assert_eq!(normalize_number(" +996 (555) 01-02-03 "), "+996555010203");
        assert_eq!(normalize_number("+996-555-01-02-04"), "+996555010204");
        assert_eq!(normalize_number("996555010100"), "996555010100");
        assert_eq!(normalize_number("abc"), "");
        assert_eq!(normalize_number("+996555019900x"), "+996555019900");
    }

    #[test]
    fn lookup_by_last_nine_digits() {
        let s = Store::demo();
        assert_eq!(s.lookup("+996555010203"), "Айгерим");
        assert_eq!(s.lookup("+996555010100"), "Мама");
        let raw = s.contacts[0].number.clone();
        let prefixed = format!("00{raw}");
        assert_ne!(normalize_number(&prefixed), raw);
        assert_eq!(s.lookup(&prefixed), "Айгерим");
        assert_eq!(s.lookup("x"), "");
        assert_eq!(s.lookup("+996555019900"), "Справочная");
    }

    #[test]
    fn open_at_push_roundtrip() {
        let dir = Scratch::new("round");
        let absent = dir.0.join("no-kpeople");
        let _lock = crate::kpeople::EnvLock::acquire();
        let _env = crate::kpeople::KpeopleEnv::set(&absent);
        let mut s = Store::open_at(&dir.0);
        assert!(s.log.is_empty());
        assert!(dir.0.is_dir());
        s.push_call(LogEntry {
            number: "+996555010203".into(),
            name: "Айгерим".into(),
            dir: CallDir::Missed,
            ts_ms: 1_760_000_000_000,
            duration_s: 0,
        });
        let raw = std::fs::read_to_string(dir.0.join("calls.json")).unwrap();
        assert!(raw.contains("\"missed\""), "dir в json — lowercase");
        let s2 = Store::open_at(&dir.0);
        assert_eq!(s2.log.len(), 1);
        assert_eq!(s2.log[0].number, "+996555010203");
        assert_eq!(s2.log[0].name, "Айгерим");
        assert_eq!(s2.log[0].dir, CallDir::Missed);
        assert_eq!(s2.log[0].ts_ms, 1_760_000_000_000);
        assert_eq!(s2.log[0].duration_s, 0);
    }

    #[test]
    fn push_call_keeps_newest_500() {
        let dir = Scratch::new("cap");
        let absent = dir.0.join("no-kpeople");
        let _lock = crate::kpeople::EnvLock::acquire();
        let _env = crate::kpeople::KpeopleEnv::set(&absent);
        let mut s = Store::open_at(&dir.0);
        for i in 0..501 {
            s.push_call(LogEntry {
                number: "+996555010204".into(),
                name: "Нурлан".into(),
                dir: CallDir::Out,
                ts_ms: i,
                duration_s: 84,
            });
        }
        assert_eq!(s.log.len(), 500);
        assert_eq!(s.log[0].ts_ms, 500);
        assert_eq!(s.log[499].ts_ms, 1);
        let again = Store::open_at(&dir.0);
        assert_eq!(again.log.len(), 500);
        assert_eq!(again.log[0].ts_ms, 500);
        assert_eq!(again.log[0].dir, CallDir::Out);
    }

    #[test]
    fn broken_json_is_empty_log() {
        let dir = Scratch::new("bad");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(dir.0.join("calls.json"), b"{not-json").unwrap();
        let absent = dir.0.join("no-kpeople");
        let _lock = crate::kpeople::EnvLock::acquire();
        let _env = crate::kpeople::KpeopleEnv::set(&absent);
        let s = Store::open_at(&dir.0);
        assert!(s.log.is_empty());
    }

    #[test]
    fn reload_vcf_from_contacts_dir() {
        let dir = Scratch::new("vcf");
        let absent = dir.0.join("kpeople-must-not-exist");
        let _lock = crate::kpeople::EnvLock::acquire();
        let _env = crate::kpeople::KpeopleEnv::set(&absent);
        let mut s = Store::open_at(&dir.0);
        assert!(s.contacts.is_empty());
        assert!(!absent.exists(), "каталог KPeople не создаём");
        let cdir = dir.0.join("contacts");
        std::fs::create_dir_all(&cdir).unwrap();
        std::fs::write(
            cdir.join("people.vcf"),
            "BEGIN:VCARD\nFN:Мама\nTEL;TYPE=CELL:+996555010100\nCATEGORIES:favorite\nEND:VCARD\n",
        )
        .unwrap();
        std::fs::write(cdir.join("skip.txt"), "BEGIN:VCARD\nFN:Айгерим\nTEL:+996555010203\nEND:VCARD\n").unwrap();
        s.reload_contacts();
        assert!(!absent.exists());
        assert_eq!(s.contacts.len(), 1);
        assert_eq!(s.contacts[0].name, "Мама");
        assert!(s.contacts[0].favorite);
        let s2 = Store::open_at(&dir.0);
        assert_eq!(s2.contacts.len(), 1);
        assert_eq!(s2.lookup("+996555010100"), "Мама");
    }

    #[test]
    fn reload_merges_kpeople_cell_and_keeps_local_name() {
        let dir = Scratch::new("merge-store");
        let kde = Scratch::new("merge-kde");
        std::fs::create_dir_all(kde.0.join("own")).unwrap();
        std::fs::write(
            kde.0.join("people.vcf"),
            "\
BEGIN:VCARD
VERSION:3.0
FN:Чужая
TEL;TYPE=HOME:+996555000001
TEL;TYPE=CELL:+996555010100
X-KADDRESSBOOK-X-FAVORITES:TRUE
END:VCARD
BEGIN:VCARD
VERSION:3.0
FN:Справочная
EMAIL;TYPE=CELL:voice@example.test
ADR;TYPE=HOME:;;+996555010203;;;;
TEL;TYPE=HOME:+996555000003
TEL;TYPE=VOICE:+996555019900
END:VCARD
",
        )
        .unwrap();
        std::fs::write(
            kde.0.join("own").join("nurlan.vcard"),
            "\
BEGIN:VCARD
VERSION:3.0
FN:Нурлан
TEL;TYPE=HOME:+996555000002
TEL;TYPE=CELL:+996555010204
X-KDE-FAVORITE:yes
END:VCARD
",
        )
        .unwrap();
        let cdir = dir.0.join("contacts");
        std::fs::create_dir_all(&cdir).unwrap();
        std::fs::write(
            cdir.join("a.vcf"),
            "BEGIN:VCARD\nFN:Мама\nTEL:+996555010100\nEND:VCARD\n",
        )
        .unwrap();
        std::fs::write(cdir.join("b.vcf"), "BEGIN:VCARD\nTEL:+996555010204\nEND:VCARD\n").unwrap();
        std::fs::create_dir_all(&dir.0).unwrap();
        let journal = b"[]\n";
        std::fs::write(dir.0.join("calls.json"), journal).unwrap();
        let before = std::fs::read_dir(&kde.0).unwrap().count();

        let _lock = crate::kpeople::EnvLock::acquire();
        let _env = crate::kpeople::KpeopleEnv::set(&kde.0);
        let s = Store::open_at(&dir.0);

        assert_eq!(std::fs::read(dir.0.join("calls.json")).unwrap(), journal);
        assert_eq!(std::fs::read_dir(&kde.0).unwrap().count(), before);
        assert!(kde.0.join("people.vcf").is_file());
        assert!(kde.0.join("own").join("nurlan.vcard").is_file());
        assert_eq!(s.contacts.len(), 3);
        assert_eq!(s.contacts[0].name, "Мама");
        assert_eq!(s.contacts[0].number, "+996555010100");
        assert!(s.contacts[0].favorite);
        assert_eq!(s.contacts[1].name, "Нурлан");
        assert_eq!(s.contacts[1].number, "+996555010204");
        assert!(s.contacts[1].favorite);
        assert_eq!(s.contacts[2].name, "Справочная");
        assert_eq!(s.contacts[2].number, "+996555019900");
        assert!(!s.contacts[2].favorite);
    }

    #[test]
    fn demo_dir_empty_and_three_favorites() {
        let s = Store::demo();
        assert!(s.dir.as_os_str().is_empty());
        assert_eq!(s.favorites().len(), 3);
        assert_eq!(s.favorites()[0].name, "Айгерим");
        assert!(!s.contacts[3].favorite);
        assert_eq!(s.contacts[3].name, "Справочная");
        assert_eq!(s.log[0].dir, CallDir::Missed);
        assert_eq!(s.log[0].duration_s, 0);
        assert_eq!(s.log[1].name, "Нурлан");
        assert_eq!(s.log[1].duration_s, 84);
        assert_eq!(s.log[2].name, "Мама");
        assert_eq!(s.log[2].duration_s, 40);
        assert_eq!(s.log[0].ts_ms, 1_760_000_000_000);
        assert_eq!(s.log[3].number, "+996555010299");
        assert_eq!(s.log[3].name, "Спам");
        assert_eq!(s.log[3].dir, CallDir::Blocked);
        assert_eq!(s.log[3].duration_s, 0);
    }

    #[test]
    fn blocked_dir_serde_roundtrip_and_push() {
        let entry = LogEntry {
            number: "+996555010299".into(),
            name: "Спам".into(),
            dir: CallDir::Blocked,
            ts_ms: 1_760_000_000_000,
            duration_s: 0,
        };
        let json = serde_json::to_string(&entry).unwrap();
        assert!(json.contains("\"blocked\""), "{json}");
        let back: LogEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back, entry);

        let dir = Scratch::new("blocked");
        let absent = dir.0.join("no-kpeople");
        let _lock = crate::kpeople::EnvLock::acquire();
        let _env = crate::kpeople::KpeopleEnv::set(&absent);
        let mut s = Store::open_at(&dir.0);
        s.push_call(entry);
        assert_eq!(s.log.len(), 1);
        assert_eq!(s.log[0].dir, CallDir::Blocked);
        assert_eq!(s.log[0].name, "Спам");
        assert_eq!(s.log[0].number, "+996555010299");
        assert_eq!(s.log[0].duration_s, 0);
        let raw = std::fs::read_to_string(dir.0.join("calls.json")).unwrap();
        assert!(raw.contains("\"blocked\""), "{raw}");
    }

    #[test]
    fn format_number_groups_kg() {
        assert_eq!(format_number("+996555010203"), "+996 555 010 203");
        assert_eq!(format_number("0555010203"), "+996 555 010 203");
        assert_eq!(format_number("+996 555 010 203"), "+996 555 010 203");
        assert_eq!(format_number("112"), "112");
    }

    #[test]
    fn format_when_is_local_day_time() {
        let s = format_when(1_760_000_000_000);
        assert_eq!(s.len(), 11, "{s}");
        assert_eq!(&s[2..3], ".");
        assert_eq!(&s[5..6], " ");
        assert_eq!(&s[8..9], ":");
    }
}
