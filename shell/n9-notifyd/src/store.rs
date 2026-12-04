//! Состояние уведомлений: список, лимит, группировка, сохранение, таймеры, звук, вибро.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const LIMIT: usize = 50;
/// Серверный срок, если клиент передал expire_timeout < 0.
pub const DEFAULT_EXPIRE_MS: i64 = 5000;
pub const MAX_IMAGE_SIDE: i32 = 4096;
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Потолки на поля от клиента: 50 записей в памяти и в json не должны раздуваться одним Notify.
pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_ICON_BYTES: usize = 1024;
pub const MAX_SUMMARY_BYTES: usize = 512;
pub const MAX_BODY_BYTES: usize = 4096;
/// Сырой текст до вычистки разметки (ограничивает работу `markup::strip`).
pub const MAX_RAW_TEXT_BYTES: usize = 32 * 1024;
pub const MAX_ACTIONS: usize = 8;
pub const MAX_ACTION_BYTES: usize = 128;
/// Одновременно живых потоков звука/вибро; остальные уведомления приходят без сигнала.
pub const MAX_FEEDBACK: usize = 2;
/// Зависший pw-play убиваем через столько.
pub const SOUND_MAX_MS: u64 = 15_000;
pub const SOUND_THEME_DIR: &str = "/usr/share/sounds/freedesktop/stereo";

/// Причины закрытия по спецификации.
pub const R_EXPIRED: u32 = 1;
pub const R_DISMISSED: u32 = 2;
pub const R_CLOSED: u32 = 3;
pub const R_UNDEFINED: u32 = 4;

/// Срок истечения. None — не закрывать по таймеру.
/// urgency >= 2 не истекает; timeout > 0 — ровно столько мс; 0 — никогда; < 0 — [`DEFAULT_EXPIRE_MS`].
pub fn expire_deadline(urgency: u8, timeout_ms: i32, now_ms: i64) -> Option<i64> {
    if urgency >= 2 || timeout_ms == 0 {
        return None;
    }
    let delta = if timeout_ms > 0 { i64::from(timeout_ms) } else { DEFAULT_EXPIRE_MS };
    Some(now_ms.saturating_add(delta))
}

/// Обрезка по границе символа (UTF-8) до `max` байт.
pub fn clamp_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Пары (id, текст): не больше MAX_ACTIONS пар, пустой ключ отбрасывается, длинные строки режутся.
pub fn clamp_actions(actions: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for pair in actions.chunks(2).take(MAX_ACTIONS) {
        if pair.len() < 2 || pair[0].is_empty() {
            continue;
        }
        out.push(clamp_bytes(&pair[0], MAX_ACTION_BYTES));
        out.push(clamp_bytes(&pair[1], MAX_ACTION_BYTES));
    }
    out
}

/// Файл для pw-play или None — процесс не запускать.
/// `show_popup` уже учитывает DND. suppress-sound → тишина.
/// Иначе существующий sound-file (даже при urgency 0); иначе `{sound-name}.oga` в теме;
/// иначе urgency >= 2: `alarm-clock-elapsed`, `bell`, `dialog-warning`, затем дефолт;
/// urgency 0 без своего звука молчит; иначе дефолт.
#[allow(clippy::too_many_arguments)]
pub fn choose_sound(
    show_popup: bool,
    suppress_sound: bool,
    urgency: u8,
    sound_file: &str,
    sound_name: &str,
    theme_dir: &Path,
    default_sound: Option<&str>,
) -> Option<String> {
    if !show_popup || suppress_sound {
        return None;
    }
    if let Some(p) = regular_file_str(Path::new(sound_file)) {
        return Some(p);
    }
    if let Some(p) = theme_sound(theme_dir, sound_name) {
        return Some(p);
    }
    if urgency >= 2 {
        for name in ["alarm-clock-elapsed", "bell", "dialog-warning"] {
            if let Some(p) = theme_sound(theme_dir, name) {
                return Some(p);
            }
        }
    } else if urgency == 0 {
        return None;
    }
    default_sound.and_then(|p| regular_file_str(Path::new(p)))
}

fn regular_file_str(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() || !path.is_file() {
        return None;
    }
    path.to_str().map(str::to_string)
}

/// sound-name → `{theme}/stereo` уже в `theme_dir`: один компонент имени, файл `{name}.oga`.
fn theme_sound(theme_dir: &Path, name: &str) -> Option<String> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return None;
    }
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(std::path::Component::Normal(n)), None) => regular_file_str(&theme_dir.join(format!("{}.oga", n.to_string_lossy()))),
        _ => None,
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Notif {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
    pub ts_ms: i64,
    pub urgency: u8,
    pub category: String,
    pub desktop_entry: String,
    /// Путь к картинке (кэш PNG или image-path), пусто если нет.
    pub image: String,
    pub resident: bool,
    pub transient: bool,
    /// Абсолютное время истечения (мс unix), None = не истекает.
    pub expires_at_ms: Option<i64>,
}

impl Notif {
    pub fn has_action(&self, key: &str) -> bool {
        self.actions.chunks(2).any(|c| c[0] == key)
    }
    /// Показывается ли всплывашка при «Не беспокоить».
    pub fn breaks_dnd(&self) -> bool {
        self.urgency >= 2 || self.category == "call.incoming" || self.category.starts_with("x-n9.call")
    }
}

#[derive(Serialize, Deserialize, Default, Debug)]
pub struct Store {
    pub items: Vec<Notif>, // от старых к новым
    pub next_id: u32,
    pub dnd: bool,
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Пачка по приложению. `sorted()` по-прежнему группирует только по `app_name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub key: String,
    pub app_name: String, // имя самого свежего в группе
    pub count: usize,
    pub ids: Vec<u32>, // новые первые
}

/// desktop-entry, иначе app_name, иначе «Приложение».
fn group_key(n: &Notif) -> &str {
    if !n.desktop_entry.is_empty() {
        &n.desktop_entry
    } else if !n.app_name.is_empty() {
        &n.app_name
    } else {
        "Приложение"
    }
}

impl Store {
    /// Выделить id: reuse replaces_id, если он есть в списке, иначе новый.
    pub fn alloc_id(&mut self, replaces: u32) -> u32 {
        if replaces != 0 && self.items.iter().any(|n| n.id == replaces) {
            return replaces;
        }
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let id = self.next_id;
        self.next_id = if id == u32::MAX { 1 } else { id + 1 };
        id
    }

    /// Вставить/заменить. Возвращает id вытесненных лимитом.
    pub fn put(&mut self, n: Notif) -> Vec<u32> {
        if let Some(pos) = self.items.iter().position(|x| x.id == n.id) {
            self.items.remove(pos); // заменённое поднимается как новое
        }
        self.items.push(n);
        let mut evicted = vec![];
        while self.items.len() > LIMIT {
            evicted.push(self.items.remove(0).id);
        }
        evicted
    }

    pub fn remove(&mut self, id: u32) -> Option<Notif> {
        let pos = self.items.iter().position(|x| x.id == id)?;
        Some(self.items.remove(pos))
    }

    /// Порядок для List: группы по app_name (группа с самым свежим уведомлением первой),
    /// внутри группы — новые сверху.
    pub fn sorted(&self) -> Vec<&Notif> {
        let mut apps: Vec<&str> = vec![];
        for n in self.items.iter().rev() {
            if !apps.contains(&n.app_name.as_str()) {
                apps.push(&n.app_name);
            }
        }
        let mut out = vec![];
        for a in apps {
            out.extend(self.items.iter().rev().filter(|n| n.app_name == a));
        }
        out
    }

    /// Группы: у кого новее самый новый элемент, та раньше. Внутри — новые id первые.
    pub fn groups(&self) -> Vec<Group> {
        let mut keys: Vec<&str> = Vec::new();
        for n in self.items.iter().rev() {
            let k = group_key(n);
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
        keys.into_iter()
            .map(|key| {
                let members: Vec<&Notif> = self.items.iter().rev().filter(|n| group_key(n) == key).collect();
                let app_name = members.first().map(|n| n.app_name.clone()).unwrap_or_default();
                let ids: Vec<u32> = members.iter().map(|n| n.id).collect();
                Group { key: key.to_string(), app_name, count: ids.len(), ids }
            })
            .collect()
    }

    pub fn next_deadline(&self) -> Option<i64> {
        self.items.iter().filter_map(|n| n.expires_at_ms).min()
    }
}

/// События для потока-рассыльщика сигналов D-Bus.
#[derive(Debug, Clone, PartialEq)]
pub enum Ev {
    Closed(u32, u32),
    Action(u32, String),
    Changed,
    Popup(u32),
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub state_file: PathBuf,
    pub cache_dir: PathBuf,
    /// Список desktop-id без всплывашки и звука. Каталог — `N9_CONFIG_DIR` или `~/.config/n9`.
    pub notify_apps: PathBuf,
}

fn n9_config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("N9_CONFIG_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let base = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{home}/.config"));
    PathBuf::from(base).join("n9")
}

impl Paths {
    pub fn from_env() -> Paths {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let state = std::env::var("XDG_STATE_HOME").unwrap_or_else(|_| format!("{home}/.local/state"));
        let cache = std::env::var("XDG_CACHE_HOME").unwrap_or_else(|_| format!("{home}/.cache"));
        Paths {
            state_file: PathBuf::from(state).join("n9/notifications.json"),
            cache_dir: PathBuf::from(cache).join("n9/notif"),
            notify_apps: n9_config_dir().join("notify-apps"),
        }
    }
}

pub struct Shared {
    pub m: Mutex<Store>,
    pub cv: Condvar,
    pub tx: Sender<Ev>,
    pub paths: Paths,
    /// Файл демона по умолчанию. None — звук выключен флагом.
    pub sound: Option<String>,
}

/// Распакованное изображение image-data.
pub struct RawImage {
    pub w: i32,
    pub h: i32,
    pub rowstride: i32,
    pub alpha: bool,
    pub bits: i32,
    pub channels: i32,
    pub data: Vec<u8>,
}

pub struct NotifyIn {
    pub app_name: String,
    pub replaces: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
    pub urgency: u8,
    pub category: String,
    pub desktop_entry: String,
    pub image_path: String,
    pub image_data: Option<RawImage>,
    pub resident: bool,
    pub transient: bool,
    pub timeout_ms: i32,
    pub sound_file: String,
    pub sound_name: String,
    pub suppress_sound: bool,
    pub suppress_vibrate: bool,
    pub force_vibrate: bool,
}

/// Длительности импульсов, мс. Пустой вектор — узел мотора не открывать.
/// Между двумя импульсами пауза 70 мс; в вектор она не входит.
/// Строки файла `notify-apps`: один desktop-id. Пустые и строки с `#` пропускаются.
pub fn parse_notify_apps(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|s| s.to_string())
        .collect()
}

pub fn load_notify_apps(path: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(path).map(|s| parse_notify_apps(&s)).unwrap_or_default()
}

/// Список глушит всплывашку и звук. Срочное, `call.incoming` и `x-n9.call*` — нет.
/// Совпадение по `desktop-entry` или по имени приложения, если оно равно id.
pub fn app_muted(ids: &BTreeSet<String>, desktop_entry: &str, app_name: &str, urgency: u8, category: &str) -> bool {
    if urgency >= 2 || category == "call.incoming" || category.starts_with("x-n9.call") {
        return false;
    }
    let hit = |s: &str| {
        let s = s.trim();
        !s.is_empty() && ids.contains(s)
    };
    hit(desktop_entry) || hit(app_name)
}

/// force — один импульс 30 мс даже при urgency 0. suppress и отсутствие popup глушат и force.
pub fn vibe_pulses(show_popup: bool, suppress_vibrate: bool, force_vibrate: bool, urgency: u8) -> Vec<u32> {
    if !show_popup || suppress_vibrate {
        return Vec::new();
    }
    if force_vibrate {
        return vec![30];
    }
    if urgency >= 2 {
        return vec![40, 40];
    }
    if urgency >= 1 {
        return vec![35];
    }
    Vec::new()
}

/// (w, h, channels, rowstride), если буфер годится для PNG. Иначе None — картинку не пишем.
fn image_layout(im: &RawImage) -> Option<(usize, usize, usize, usize)> {
    if im.bits != 8 || (im.channels != 3 && im.channels != 4) {
        return None;
    }
    if im.w <= 0 || im.h <= 0 || im.w > MAX_IMAGE_SIDE || im.h > MAX_IMAGE_SIDE {
        return None;
    }
    if im.data.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let w = im.w as usize;
    let h = im.h as usize;
    let ch = im.channels as usize;
    let row_bytes = w.checked_mul(ch)?;
    // rowstride 0 в спеке — плотная строка (width * channels). Отрицательный stride — мусор.
    let stride = if im.rowstride > 0 {
        im.rowstride as usize
    } else if im.rowstride == 0 {
        row_bytes
    } else {
        return None;
    };
    if stride < row_bytes {
        return None;
    }
    // Спека: длина не меньше (height-1)*rowstride + width*channels. Лишние байты в конце допустимы.
    let need = stride.checked_mul(h - 1)?.checked_add(row_bytes)?;
    if im.data.len() < need {
        return None;
    }
    Some((w, h, ch, stride))
}

/// %XX из file:// URI (пробелы и кириллица в путях).
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// image-path: снять file://, отдать абсолютный путь к обычному файлу ≤ 8 МиБ. Иначе пусто. В кэш не копировать.
pub fn resolve_image_path(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let decoded;
    let s = match raw.strip_prefix("file://") {
        Some(rest) => {
            decoded = percent_decode(rest);
            decoded.as_str()
        }
        None => raw,
    };
    let path = Path::new(s);
    if !path.is_absolute() {
        return String::new();
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_IMAGE_BYTES as u64 => s.to_string(),
        _ => String::new(),
    }
}

/// Удалить `<id>.png` из кэша, для которых нет записи (истекли/transient/вытеснены, пока демон не работал).
pub fn sweep_orphan_images(dir: &Path, st: &Store) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let keep: BTreeSet<u32> = st.items.iter().map(|n| n.id).collect();
    let mut removed = 0;
    for e in rd.filter_map(|e| e.ok()) {
        let name = e.file_name();
        let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".png")) else { continue };
        let Ok(id) = stem.parse::<u32>() else { continue };
        if !keep.contains(&id) && std::fs::remove_file(e.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

impl Shared {
    pub fn new(paths: Paths, tx: Sender<Ev>, sound: Option<String>) -> Shared {
        let mut st: Store = std::fs::read(&paths.state_file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let now = now_ms();
        st.items.retain(|n| !n.transient && n.expires_at_ms.map_or(true, |e| e > now));
        let max = st.items.iter().map(|n| n.id).max().unwrap_or(0);
        if st.next_id <= max {
            st.next_id = max.wrapping_add(1).max(1);
        }
        while st.items.len() > LIMIT {
            st.items.remove(0);
        }
        sweep_orphan_images(&paths.cache_dir, &st);
        Shared { m: Mutex::new(st), cv: Condvar::new(), tx, paths, sound }
    }

    pub fn lock(&self) -> MutexGuard<'_, Store> {
        self.m.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, st: &Store) {
        // transient живёт только в памяти: в json его нет, next_id и dnd сохраняем.
        let dump = Store {
            items: st.items.iter().filter(|n| !n.transient).cloned().collect(),
            next_id: st.next_id,
            dnd: st.dnd,
        };
        let p = &self.paths.state_file;
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(js) = serde_json::to_vec(&dump) {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, js).is_ok() {
                let _ = std::fs::rename(&tmp, p);
            }
        }
    }

    pub fn img_path(&self, id: u32) -> PathBuf {
        self.paths.cache_dir.join(format!("{id}.png"))
    }

    fn drop_image(&self, id: u32) {
        let _ = std::fs::remove_file(self.img_path(id));
    }

    pub fn save_png(&self, id: u32, im: &RawImage) -> bool {
        let Some((w, h, ch, stride)) = image_layout(im) else { return false };
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            let row = &im.data[y * stride..];
            for x in 0..w {
                let p = &row[x * ch..];
                rgba.extend_from_slice(&[p[0], p[1], p[2], if ch == 4 && im.alpha { p[3] } else { 255 }]);
            }
        }
        let _ = std::fs::create_dir_all(&self.paths.cache_dir);
        let path = self.img_path(id);
        let Ok(f) = std::fs::File::create(&path) else { return false };
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let ok = enc.write_header().and_then(|mut wr| wr.write_image_data(&rgba)).is_ok();
        if !ok {
            let _ = std::fs::remove_file(&path);
        }
        ok
    }

    /// Notify: возвращает id. Сначала Closed вытесненных, затем Changed, затем Popup — только если всплывашка разрешена.
    pub fn notify(&self, a: NotifyIn) -> u32 {
        let muted = app_muted(&load_notify_apps(&self.paths.notify_apps), &a.desktop_entry, &a.app_name, a.urgency, &a.category);
        let mut st = self.lock();
        let id = st.alloc_id(a.replaces);
        let mut image = String::new();
        if let Some(im) = &a.image_data {
            if self.save_png(id, im) {
                image = self.img_path(id).to_string_lossy().into_owned();
            }
        }
        if image.is_empty() {
            image = resolve_image_path(&a.image_path);
        }
        if image.is_empty() || !image.starts_with(self.paths.cache_dir.to_string_lossy().as_ref()) {
            self.drop_image(id); // старая картинка заменённого уведомления
        }
        let now = now_ms();
        let n = Notif {
            id,
            app_name: clamp_bytes(&a.app_name, MAX_NAME_BYTES),
            app_icon: clamp_bytes(&a.app_icon, MAX_ICON_BYTES),
            summary: clamp_bytes(&crate::markup::strip(&clamp_bytes(&a.summary, MAX_RAW_TEXT_BYTES)), MAX_SUMMARY_BYTES),
            body: clamp_bytes(&crate::markup::strip(&clamp_bytes(&a.body, MAX_RAW_TEXT_BYTES)), MAX_BODY_BYTES),
            actions: clamp_actions(a.actions),
            ts_ms: now,
            urgency: a.urgency,
            category: clamp_bytes(&a.category, MAX_NAME_BYTES),
            desktop_entry: clamp_bytes(&a.desktop_entry, MAX_NAME_BYTES),
            image,
            resident: a.resident,
            transient: a.transient,
            expires_at_ms: expire_deadline(a.urgency, a.timeout_ms, now),
        };
        let popup = (!st.dnd || n.breaks_dnd()) && !muted;
        let evicted = st.put(n);
        for e in &evicted {
            self.drop_image(*e);
        }
        self.save(&st);
        drop(st);
        for e in evicted {
            let _ = self.tx.send(Ev::Closed(e, R_UNDEFINED));
        }
        let _ = self.tx.send(Ev::Changed);
        if popup {
            let _ = self.tx.send(Ev::Popup(id));
        }
        self.cv.notify_all();
        // Звук и вибро после сигналов, один фоновый поток: D-Bus не ждёт pw-play и мотор.
        let sound = choose_sound(
            popup,
            a.suppress_sound,
            a.urgency,
            &a.sound_file,
            &a.sound_name,
            Path::new(SOUND_THEME_DIR),
            self.sound.as_deref(),
        );
        let pulses = vibe_pulses(popup, a.suppress_vibrate, a.force_vibrate, a.urgency);
        play_feedback(sound, pulses);
        id
    }

    pub fn close(&self, id: u32, reason: u32) -> bool {
        let mut st = self.lock();
        let ok = st.remove(id).is_some();
        if ok {
            self.drop_image(id);
            self.save(&st);
        }
        drop(st);
        if ok {
            let _ = self.tx.send(Ev::Closed(id, reason));
            let _ = self.tx.send(Ev::Changed);
            self.cv.notify_all();
        }
        ok
    }

    pub fn dismiss_all(&self) {
        let mut st = self.lock();
        let ids: Vec<u32> = st.items.iter().map(|n| n.id).collect();
        st.items.clear();
        self.save(&st);
        drop(st);
        for id in &ids {
            self.drop_image(*id);
            let _ = self.tx.send(Ev::Closed(*id, R_DISMISSED));
        }
        if !ids.is_empty() {
            let _ = self.tx.send(Ev::Changed);
        }
    }

    /// Вызвать действие. Err — текст ошибки.
    pub fn invoke(&self, id: u32, action: &str) -> Result<(), String> {
        let st = self.lock();
        let Some(n) = st.items.iter().find(|n| n.id == id) else {
            return Err(format!("нет уведомления {id}"));
        };
        if !n.has_action(action) {
            return Err(format!("у уведомления {id} нет действия {action}"));
        }
        let resident = n.resident;
        drop(st);
        let _ = self.tx.send(Ev::Action(id, action.to_string()));
        if !resident {
            self.close(id, R_DISMISSED);
        }
        Ok(())
    }

    pub fn set_dnd(&self, v: bool) {
        let mut st = self.lock();
        st.dnd = v;
        self.save(&st);
    }

    /// Поток таймеров истечения. Никаких периодических пробуждений: ждём ближайший дедлайн.
    pub fn run_timers(&self) {
        let mut st = self.lock();
        loop {
            let now = now_ms();
            let due: Vec<u32> =
                st.items.iter().filter(|n| n.expires_at_ms.map_or(false, |e| e <= now)).map(|n| n.id).collect();
            if !due.is_empty() {
                drop(st);
                for id in due {
                    self.close(id, R_EXPIRED);
                }
                st = self.lock();
                continue;
            }
            st = match st.next_deadline() {
                Some(d) => {
                    let wait = Duration::from_millis((d - now).max(1) as u64);
                    self.cv.wait_timeout(st, wait).unwrap_or_else(|e| e.into_inner()).0
                }
                None => self.cv.wait(st).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

static FEEDBACK_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Занять слот обратной связи. false — уже идут MAX_FEEDBACK штук (шквал Notify не плодит процессы).
fn feedback_acquire(counter: &std::sync::atomic::AtomicUsize, max: usize) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    counter.fetch_update(SeqCst, SeqCst, |n| if n < max { Some(n + 1) } else { None }).is_ok()
}

/// Ждать процесс не дольше `limit`, потом убить. Возвращает true, если пришлось убить.
fn wait_or_kill(child: &mut std::process::Child, limit: Duration) -> bool {
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return false,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return true;
            }
        }
    }
}

fn play_feedback(sound: Option<String>, pulses: Vec<u32>) {
    if sound.is_none() && pulses.is_empty() {
        return;
    }
    if !feedback_acquire(&FEEDBACK_ACTIVE, MAX_FEEDBACK) {
        return;
    }
    std::thread::spawn(move || {
        let mut child = sound.and_then(|file| {
            std::process::Command::new("pw-play")
                .arg(&file)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()
        });
        if !pulses.is_empty() {
            play_vibe(&pulses);
        }
        if let Some(c) = child.as_mut() {
            wait_or_kill(c, Duration::from_millis(SOUND_MAX_MS));
        }
        FEEDBACK_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    });
}

/// linux/input-event-codes.h. В libc 0.2 этих констант нет (есть только EV_MAX/FF_MAX).
const EV_FF: u16 = 0x15;
const FF_RUMBLE: u16 = 0x50;
const VIBE_GAP_MS: u64 = 70;
const VIBE_STRONG: u16 = 0xC000;

fn vibe_log_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| eprintln!("n9-notifyd: вибро недоступно"));
}

/// `N9_VIBRATOR` — готовый event-узел, sysfs не смотрим. Иначе первое input* с «vib» в имени.
fn vibrator_node() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("N9_VIBRATOR") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let rd = std::fs::read_dir("/sys/class/input").ok()?;
    let mut ents: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    ents.sort_by_key(|e| {
        let name = e.file_name();
        let s = name.to_string_lossy();
        s.strip_prefix("input").and_then(|n| n.parse::<u32>().ok()).unwrap_or(u32::MAX)
    });
    for ent in ents {
        let Ok(name) = std::fs::read_to_string(ent.path().join("name")) else { continue };
        if !name.to_ascii_lowercase().contains("vib") {
            continue;
        }
        let s = ent.file_name().to_string_lossy().into_owned();
        let Some(n) = s.strip_prefix("input") else { continue };
        if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) {
            return Some(PathBuf::from(format!("/dev/input/event{n}")));
        }
    }
    None
}

fn rumble_effect(ms: u32) -> libc::ff_effect {
    let mut effect: libc::ff_effect = unsafe { std::mem::zeroed() };
    effect.type_ = FF_RUMBLE;
    effect.id = -1;
    effect.replay.length = u16::try_from(ms).unwrap_or(u16::MAX);
    effect.replay.delay = 0;
    let rumble = libc::ff_rumble_effect { strong_magnitude: VIBE_STRONG, weak_magnitude: 0 };
    // libc кладёт union в массив: rumble — первый член, с начала `u`.
    debug_assert!(std::mem::size_of::<libc::ff_rumble_effect>() <= std::mem::size_of_val(&effect.u));
    unsafe {
        std::ptr::copy_nonoverlapping(
            &rumble as *const libc::ff_rumble_effect as *const u8,
            std::ptr::addr_of_mut!(effect.u).cast::<u8>(),
            std::mem::size_of::<libc::ff_rumble_effect>(),
        );
    }
    effect
}

fn write_ff(fd: libc::c_int, id: libc::__s16, value: i32) -> bool {
    let mut ev: libc::input_event = unsafe { std::mem::zeroed() };
    ev.type_ = EV_FF;
    ev.code = id as libc::__u16;
    ev.value = value;
    let want = std::mem::size_of::<libc::input_event>();
    let n = unsafe { libc::write(fd, &ev as *const libc::input_event as *const libc::c_void, want) };
    n == want as isize
}

/// EVIOCRMFF: ядро берёт id значением аргумента, не указателем (`(int)(unsigned long)arg`).
fn erase_effect(fd: libc::c_int, id: libc::__s16) {
    let cmd = libc::_IOW::<i32>(b'E' as u32, 0x81);
    unsafe {
        let _ = libc::ioctl(fd, cmd, id as libc::c_ulong);
    }
}

fn vibe_one(fd: libc::c_int, ms: u32) -> bool {
    let mut effect = rumble_effect(ms);
    let upload = libc::_IOW::<libc::ff_effect>(b'E' as u32, 0x80);
    let rc = unsafe { libc::ioctl(fd, upload, &mut effect as *mut libc::ff_effect) };
    if rc < 0 || effect.id < 0 {
        return false;
    }
    if !write_ff(fd, effect.id, 1) {
        erase_effect(fd, effect.id);
        return false;
    }
    std::thread::sleep(Duration::from_millis(u64::from(effect.replay.length)));
    let _ = write_ff(fd, effect.id, 0);
    erase_effect(fd, effect.id);
    true
}

/// feedbackd не зовём: в профиле телефона он даёт либо звук, либо вибро. Ошибки демона не роняют.
fn play_vibe(pulses: &[u32]) {
    if pulses.is_empty() {
        return;
    }
    static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = vibrator_node() else {
        vibe_log_once();
        return;
    };
    let file = match std::fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(f) => f,
        Err(_) => {
            vibe_log_once();
            return;
        }
    };
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    for (i, &ms) in pulses.iter().enumerate() {
        if !vibe_one(fd, ms) {
            vibe_log_once();
            return;
        }
        if i + 1 < pulses.len() {
            std::thread::sleep(Duration::from_millis(VIBE_GAP_MS));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(id: u32, app: &str) -> Notif {
        Notif { id, app_name: app.into(), ..Default::default() }
    }

    fn inn(summary: &str) -> NotifyIn {
        NotifyIn {
            app_name: "app".into(),
            replaces: 0,
            app_icon: String::new(),
            summary: summary.into(),
            body: String::new(),
            actions: vec![],
            urgency: 1,
            category: String::new(),
            desktop_entry: String::new(),
            image_path: String::new(),
            image_data: None,
            resident: false,
            transient: false,
            timeout_ms: 0,
            sound_file: String::new(),
            sound_name: String::new(),
            suppress_sound: false,
            suppress_vibrate: false,
            force_vibrate: false,
        }
    }

    fn raw(w: i32, h: i32, stride: i32, ch: i32, bits: i32, data: Vec<u8>) -> RawImage {
        RawImage { w, h, rowstride: stride, alpha: ch == 4, bits, channels: ch, data }
    }

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tmp(name: &str) -> Tmp {
        let p = std::env::temp_dir().join(format!("n9nd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
    fn open(dir: &Path, sound: Option<String>) -> (Shared, std::sync::mpsc::Receiver<Ev>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let s = Shared::new(
            Paths { state_file: dir.join("notifications.json"), cache_dir: dir.join("cache"), notify_apps: dir.join("notify-apps") },
            tx,
            sound,
        );
        (s, rx)
    }
    fn drain(rx: &std::sync::mpsc::Receiver<Ev>) -> Vec<Ev> {
        let mut v = vec![];
        while let Ok(e) = rx.try_recv() {
            v.push(e);
        }
        v
    }

    #[test]
    fn limit_and_group() {
        let mut s = Store::default();
        for i in 1..=60 {
            let id = s.alloc_id(0);
            let ev = s.put(n(id, if i % 2 == 0 { "a" } else { "b" }));
            if i > 50 {
                assert_eq!(ev, vec![i - 50]);
            }
        }
        assert_eq!(s.items.len(), 50);
        let v = s.sorted();
        // группа b (id 59 последний нечётный? последний = 60 -> a) первой
        assert_eq!(v[0].app_name, "a");
        let first_b = v.iter().position(|x| x.app_name == "b").unwrap();
        assert!(v[..first_b].iter().all(|x| x.app_name == "a"));
        assert!(v[0].id > v[1].id);
    }
    #[test]
    fn replace_keeps_id() {
        let mut s = Store::default();
        let a = s.alloc_id(0);
        s.put(n(a, "x"));
        assert_eq!(s.alloc_id(a), a);
        assert_ne!(s.alloc_id(999), 999);
    }
    #[test]
    fn dnd_rules() {
        let mut x = n(1, "x");
        assert!(!x.breaks_dnd());
        x.urgency = 2;
        assert!(x.breaks_dnd());
        x.urgency = 1;
        x.category = "x-n9.call".into();
        assert!(x.breaks_dnd());
        x.category = "call.incoming".into();
        assert!(x.breaks_dnd());
    }

    #[test]
    fn notify_apps_mute_popup_keep_history() {
        let ids = parse_notify_apps("# комментарий\n\norg.example.Mail\n");
        assert!(app_muted(&ids, "org.example.Mail", "Почта", 1, ""));
        assert!(app_muted(&ids, "", "org.example.Mail", 1, "device"));
        assert!(!app_muted(&ids, "org.example.Mail", "Почта", 2, ""));
        assert!(!app_muted(&ids, "org.example.Mail", "Почта", 1, "call.incoming"));
        assert!(!app_muted(&ids, "org.example.Mail", "Почта", 1, "x-n9.call.ring"));
        assert!(!app_muted(&ids, "org.example.Other", "Другое", 1, ""));
        assert!(!app_muted(&parse_notify_apps(""), "org.example.Mail", "Почта", 1, ""));
        assert!(!app_muted(&parse_notify_apps("\n# only\n"), "", "", 1, ""));

        let t = tmp("apps");
        std::fs::write(t.0.join("notify-apps"), "org.example.Mail\n").unwrap();
        let (s, rx) = open(&t.0, None);
        let mut a = inn("письмо");
        a.desktop_entry = "org.example.Mail".into();
        a.app_name = "Почта".into();
        let id = s.notify(a);
        let ev = drain(&rx);
        assert!(ev.contains(&Ev::Changed));
        assert!(!ev.iter().any(|e| matches!(e, Ev::Popup(_))));
        assert_eq!(s.lock().items.len(), 1);
        assert_eq!(s.lock().items[0].id, id);

        let mut urgent = inn("срочно");
        urgent.desktop_entry = "org.example.Mail".into();
        urgent.urgency = 2;
        s.notify(urgent);
        let ev = drain(&rx);
        assert!(ev.iter().any(|e| matches!(e, Ev::Popup(_))));
    }

    #[test]
    fn expire_policy() {
        let now = 1_700_000_000_000;
        assert_eq!(DEFAULT_EXPIRE_MS, 5000);
        assert_eq!(expire_deadline(2, -1, now), None, "critical не истекает");
        assert_eq!(expire_deadline(2, 0, now), None);
        assert_eq!(expire_deadline(2, 5_000, now), None);
        assert_eq!(expire_deadline(3, 100, now), None);
        assert_eq!(expire_deadline(1, 0, now), None, "0 — никогда");
        assert_eq!(expire_deadline(0, 0, now), None);
        assert_eq!(expire_deadline(1, 300, now), Some(now + 300));
        assert_eq!(expire_deadline(0, 1, now), Some(now + 1));
        assert_eq!(expire_deadline(1, -1, now), Some(now + DEFAULT_EXPIRE_MS), "-1 не вечный");
        assert_eq!(expire_deadline(1, -5, now), Some(now + DEFAULT_EXPIRE_MS));
        assert_eq!(expire_deadline(0, i32::MIN, now), Some(now + DEFAULT_EXPIRE_MS));
    }

    #[test]
    fn notify_stores_expire_deadline() {
        let t = tmp("exw");
        let (sh, _rx) = open(&t.0, None);
        let mut c = inn("crit");
        c.urgency = 2;
        c.timeout_ms = -1;
        let id = sh.notify(c);
        assert_eq!(sh.lock().items.iter().find(|n| n.id == id).unwrap().expires_at_ms, None);

        let mut z = inn("zero");
        z.timeout_ms = 0;
        let id = sh.notify(z);
        assert_eq!(sh.lock().items.iter().find(|n| n.id == id).unwrap().expires_at_ms, None);

        let t0 = now_ms();
        let mut neg = inn("def");
        neg.timeout_ms = -1;
        let id = sh.notify(neg);
        let t1 = now_ms();
        let exp = sh.lock().items.iter().find(|n| n.id == id).unwrap().expires_at_ms.unwrap();
        assert!(exp >= t0 + DEFAULT_EXPIRE_MS && exp <= t1 + DEFAULT_EXPIRE_MS, "{exp} вне {t0}..{t1}");

        let t0 = now_ms();
        let mut pos = inn("pos");
        pos.timeout_ms = 250;
        let id = sh.notify(pos);
        let t1 = now_ms();
        let exp = sh.lock().items.iter().find(|n| n.id == id).unwrap().expires_at_ms.unwrap();
        assert!(exp >= t0 + 250 && exp <= t1 + 250, "{exp}");
    }

    #[test]
    fn sound_decision() {
        let t = tmp("snd");
        let theme = t.0.join("theme");
        std::fs::create_dir_all(&theme).unwrap();
        let named = theme.join("message.oga");
        std::fs::write(&named, b"N").unwrap();
        let custom = t.0.join("custom.oga");
        std::fs::write(&custom, b"C").unwrap();
        let def = t.0.join("default.oga");
        std::fs::write(&def, b"D").unwrap();
        let missing = t.0.join("missing.oga");
        std::fs::create_dir_all(t.0.join("not-a-file")).unwrap();
        let secret = t.0.join("secret.oga");
        std::fs::write(&secret, b"S").unwrap();

        let c = custom.to_str().unwrap();
        let d = def.to_str().unwrap();
        let named_s = named.to_str().unwrap();
        let miss = missing.to_str().unwrap();
        let dir = t.0.join("not-a-file");
        let theme = theme.as_path();

        assert_eq!(choose_sound(false, false, 1, c, "message", theme, Some(d)), None, "нет popup — нет звука");
        assert_eq!(choose_sound(true, true, 1, c, "message", theme, Some(d)), None, "suppress-sound");
        assert_eq!(choose_sound(true, false, 1, c, "message", theme, Some(d)).as_deref(), Some(c));
        assert_eq!(choose_sound(true, false, 1, "", "message", theme, Some(d)).as_deref(), Some(named_s));
        assert_eq!(choose_sound(true, false, 1, miss, "message", theme, Some(d)).as_deref(), Some(named_s));
        assert_eq!(choose_sound(true, false, 1, dir.to_str().unwrap(), "", theme, Some(d)).as_deref(), Some(d));
        assert_eq!(choose_sound(true, false, 1, "", "no-such", theme, Some(d)).as_deref(), Some(d));
        assert_eq!(choose_sound(true, false, 1, "", "", theme, Some(d)).as_deref(), Some(d));
        assert_eq!(choose_sound(true, false, 1, "", "", theme, Some(miss)), None, "дефолта нет на диске");
        assert_eq!(choose_sound(true, false, 1, "", "", theme, None), None);
        assert_eq!(choose_sound(true, false, 1, "", "../secret", theme, None), None);
        assert_eq!(choose_sound(true, false, 1, "", "a/b", theme, None), None);
        assert_eq!(choose_sound(true, false, 1, "", "..", theme, None), None);
        // звонок пробивает DND: вызывающий передаёт show_popup=true
        assert_eq!(choose_sound(true, false, 1, "", "message", theme, None).as_deref(), Some(named_s));
        assert!(secret.is_file(), "ловушка для sound-name с ..");
    }

    #[test]
    fn sound_urgency_quiet_critical_suppress() {
        let t = tmp("sndu");
        let theme_dir = t.0.join("theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        let plug = theme_dir.join("power-plug.oga");
        std::fs::write(&plug, b"P").unwrap();
        let alarm = theme_dir.join("alarm-clock-elapsed.oga");
        std::fs::write(&alarm, b"A").unwrap();
        let def = t.0.join("default.oga");
        std::fs::write(&def, b"D").unwrap();
        let custom = t.0.join("custom.oga");
        std::fs::write(&custom, b"C").unwrap();
        let theme = theme_dir.as_path();
        let d = def.to_str().unwrap();
        let plug_s = plug.to_str().unwrap();
        let alarm_s = alarm.to_str().unwrap();
        let c = custom.to_str().unwrap();

        assert_eq!(choose_sound(true, false, 0, "", "", theme, Some(d)), None, "urgency 0 без имени");
        assert_eq!(choose_sound(true, false, 0, "", "no-such", theme, Some(d)), None);
        assert_eq!(choose_sound(true, false, 0, "", "power-plug", theme, Some(d)).as_deref(), Some(plug_s));
        assert_eq!(choose_sound(true, false, 0, c, "", theme, Some(d)).as_deref(), Some(c), "явный файл и при urgency 0");
        assert_eq!(choose_sound(true, false, 2, "", "", theme, Some(d)).as_deref(), Some(alarm_s));
        assert_eq!(choose_sound(true, true, 2, "", "", theme, Some(d)), None, "suppress");
        assert_eq!(choose_sound(false, false, 2, "", "", theme, Some(d)), None);

        std::fs::remove_file(&alarm).unwrap();
        let bell = theme_dir.join("bell.oga");
        std::fs::write(&bell, b"B").unwrap();
        assert_eq!(choose_sound(true, false, 2, "", "", theme, Some(d)).as_deref(), Some(bell.to_str().unwrap()));
        std::fs::remove_file(&bell).unwrap();
        let warn = theme_dir.join("dialog-warning.oga");
        std::fs::write(&warn, b"W").unwrap();
        assert_eq!(choose_sound(true, false, 2, "", "", theme, Some(d)).as_deref(), Some(warn.to_str().unwrap()));
        std::fs::remove_file(&warn).unwrap();
        assert_eq!(choose_sound(true, false, 2, "", "", theme, Some(d)).as_deref(), Some(d), "критический дефолт");
        assert_eq!(choose_sound(true, false, 1, "", "", theme, Some(d)).as_deref(), Some(d));
        assert_eq!(choose_sound(true, false, 2, "", "power-plug", theme, Some(d)).as_deref(), Some(plug_s));
    }

    #[test]
    fn groups_desktop_entry_empty_and_replace() {
        let mut s = Store::default();
        assert!(s.groups().is_empty());

        let mut mail = n(s.alloc_id(0), "Почта");
        mail.desktop_entry = "org.kde.kmail".into();
        s.put(mail);
        let mut other = n(s.alloc_id(0), "KMail");
        other.desktop_entry = "org.kde.kmail".into();
        s.put(other);
        let mut chat = n(s.alloc_id(0), "Чат");
        s.put(chat);

        let g = s.groups();
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].key, "Чат");
        assert_eq!(g[0].app_name, "Чат");
        assert_eq!(g[0].count, 1);
        assert_eq!(g[0].ids, vec![3]);
        assert_eq!(g[1].key, "org.kde.kmail");
        assert_eq!(g[1].app_name, "KMail");
        assert_eq!(g[1].count, 2);
        assert_eq!(g[1].ids, vec![2, 1]);
        // sorted() всё ещё по app_name, не по desktop-entry
        assert_eq!(s.sorted().iter().map(|n| n.app_name.as_str()).collect::<Vec<_>>(), vec!["Чат", "KMail", "Почта"]);

        let id = s.alloc_id(2);
        assert_eq!(id, 2);
        let mut repl = n(id, "Почта");
        repl.desktop_entry = "org.kde.kmail".into();
        s.put(repl);
        let g = s.groups();
        let mail_g = g.iter().find(|x| x.key == "org.kde.kmail").unwrap();
        assert_eq!(mail_g.ids, vec![2, 1], "replaces не плодит id");
        assert_eq!(mail_g.count, 2);
        assert_eq!(mail_g.app_name, "Почта");
        assert_eq!(s.items.iter().filter(|n| n.id == 2).count(), 1);

        let mut blank = Store::default();
        blank.put(n(1, ""));
        blank.put(Notif { id: 2, ..Default::default() });
        let g = blank.groups();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].key, "Приложение");
        assert_eq!(g[0].app_name, "");
        assert_eq!(g[0].count, 2);
        assert_eq!(g[0].ids, vec![2, 1]);
    }

    #[test]
    fn vibe_pulses_matrix() {
        assert_eq!(vibe_pulses(false, false, false, 1), Vec::<u32>::new());
        assert_eq!(vibe_pulses(false, false, true, 0), Vec::<u32>::new());
        assert_eq!(vibe_pulses(true, true, true, 2), Vec::<u32>::new());
        assert_eq!(vibe_pulses(true, true, false, 1), Vec::<u32>::new());
        assert_eq!(vibe_pulses(true, false, true, 0), vec![30]);
        assert_eq!(vibe_pulses(true, false, true, 2), vec![30]);
        assert_eq!(vibe_pulses(true, false, false, 2), vec![40, 40]);
        assert_eq!(vibe_pulses(true, false, false, 9), vec![40, 40]);
        assert_eq!(vibe_pulses(true, false, false, 1), vec![35]);
        assert_eq!(vibe_pulses(true, false, false, 0), Vec::<u32>::new());
    }

    #[test]
    fn transient_skipped_on_save() {
        let t = tmp("transient");
        let (sh, rx) = open(&t.0, None);
        sh.set_dnd(true);
        let id_keep = sh.notify(inn("KEEP-NORMAL"));
        let mut tr = inn("TEMP-TRANSIENT");
        tr.transient = true;
        tr.timeout_ms = -1;
        let id_tr = sh.notify(tr);
        {
            let st = sh.lock();
            assert!(st.items.iter().any(|n| n.id == id_tr && n.transient && n.expires_at_ms.is_some()));
            assert!(st.sorted().iter().any(|n| n.id == id_tr), "в памяти и в List");
            assert!(st.items.iter().any(|n| n.id == id_keep));
        }
        let js = std::fs::read_to_string(t.0.join("notifications.json")).unwrap();
        assert!(js.contains("KEEP-NORMAL"), "{js}");
        assert!(!js.contains("TEMP-TRANSIENT"), "{js}");
        let saved: Store = serde_json::from_str(&js).unwrap();
        assert!(saved.dnd);
        assert!(saved.next_id > id_tr);
        assert!(saved.items.iter().all(|n| n.id != id_tr && !n.transient));
        assert!(saved.items.iter().any(|n| n.id == id_keep));
        drop(sh);
        drop(rx);
        let (sh2, _rx2) = open(&t.0, None);
        let st = sh2.lock();
        assert!(st.dnd);
        assert!(st.items.iter().all(|n| n.id != id_tr));
        assert!(st.items.iter().any(|n| n.id == id_keep && n.summary == "KEEP-NORMAL"));
    }

    #[test]
    fn load_drops_expired_and_transient() {
        let t = tmp("load");
        let now = now_ms();
        let st = Store {
            items: vec![
                Notif { id: 1, summary: "old".into(), expires_at_ms: Some(now - 10_000), ..Default::default() },
                Notif { id: 2, summary: "keep".into(), expires_at_ms: None, ..Default::default() },
                Notif { id: 3, summary: "soon".into(), expires_at_ms: Some(now + 60_000), ..Default::default() },
                Notif { id: 4, summary: "tmp".into(), transient: true, ..Default::default() },
            ],
            next_id: 10,
            dnd: true,
        };
        std::fs::write(t.0.join("notifications.json"), serde_json::to_vec(&st).unwrap()).unwrap();
        let (sh, _rx) = open(&t.0, None);
        let g = sh.lock();
        let ids: Vec<u32> = g.items.iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![2, 3]);
        assert!(g.dnd);
        assert_eq!(g.next_id, 10);
    }

    #[test]
    fn image_data_bounds() {
        let pad = raw(2, 1, 8, 3, 8, vec![255, 0, 0, 0, 255, 0, 9, 9]);
        assert!(image_layout(&pad).is_some(), "rowstride с хвостом, как в интеграционном тесте");
        assert!(image_layout(&raw(1, 1, 3, 3, 8, vec![0, 0, 0])).is_some());
        assert!(image_layout(&raw(1, 1, 4, 4, 8, vec![0, 0, 0, 0])).is_some());
        assert!(image_layout(&raw(2, 2, 8, 3, 8, vec![0; 14])).is_some());
        assert!(image_layout(&raw(1, 1, 1, 1, 8, vec![0])).is_none());
        assert!(image_layout(&raw(1, 1, 2, 2, 8, vec![0, 0])).is_none());
        assert!(image_layout(&raw(1, 1, 5, 5, 8, vec![0; 5])).is_none());
        assert!(image_layout(&raw(1, 1, 3, 3, 16, vec![0, 0, 0])).is_none());
        assert!(image_layout(&raw(1, 1, 3, 3, 7, vec![0, 0, 0])).is_none());
        assert!(image_layout(&raw(0, 1, 4, 4, 8, vec![0; 4])).is_none());
        assert!(image_layout(&raw(-1, 1, 4, 4, 8, vec![0; 4])).is_none());
        assert!(image_layout(&raw(1, 0, 4, 4, 8, vec![0; 4])).is_none());
        assert!(image_layout(&raw(4097, 1, 4, 4, 8, vec![0; 4])).is_none());
        assert!(image_layout(&raw(1, 4097, 4, 4, 8, vec![0; 4])).is_none());
        let side = 4096 * 3;
        assert!(image_layout(&raw(4096, 1, side, 3, 8, vec![0u8; side as usize])).is_some());
        assert!(image_layout(&raw(2, 1, 5, 3, 8, vec![0; 8])).is_none(), "rowstride < width*ch");
        assert!(image_layout(&raw(2, 1, 0, 3, 8, vec![0; 8])).is_some(), "rowstride 0 = плотная строка");
        assert!(image_layout(&raw(2, 1, 0, 3, 8, vec![0; 5])).is_none(), "плотная строка не влезает");
        assert!(image_layout(&raw(2, 1, -8, 3, 8, vec![0; 8])).is_none());
        assert!(image_layout(&raw(2, 2, 8, 3, 8, vec![0; 8])).is_none(), "буфер короче rowstride");
        assert!(image_layout(&raw(1, 2, i32::MAX, 3, 8, vec![0; 6])).is_none());
        {
            let mut data = vec![1u8, 2, 3, 255];
            data.resize(MAX_IMAGE_BYTES + 1, 0);
            assert!(image_layout(&raw(1, 1, 4, 4, 8, data)).is_none());
        }
        {
            let mut data = vec![1u8, 2, 3, 255];
            data.resize(MAX_IMAGE_BYTES, 0);
            assert!(image_layout(&raw(1, 1, 4, 4, 8, data)).is_some());
        }
        let t = tmp("png");
        let (sh, _rx) = open(&t.0, None);
        assert!(sh.save_png(7, &pad));
        assert_eq!(&std::fs::read(sh.img_path(7)).unwrap()[1..4], b"PNG");
        assert!(!sh.save_png(8, &raw(2, 1, 8, 3, 16, vec![0; 8])));
        assert!(!sh.img_path(8).exists());
    }

    #[test]
    fn image_path_absolute_only() {
        let t = tmp("ipath");
        let (sh, _rx) = open(&t.0, None);
        let pic = t.0.join("pic.png");
        std::fs::write(&pic, b"png-bytes").unwrap();
        let pic_s = pic.to_str().unwrap().to_string();

        let mut a = inn("with-path");
        a.image_path = format!("file://{pic_s}");
        let id = sh.notify(a);
        assert_eq!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image, pic_s);
        assert!(!sh.img_path(id).exists(), "image-path не копируется в кэш");

        let mut a = inn("both");
        a.image_data = Some(raw(1, 1, 4, 4, 8, vec![1, 2, 3, 255]));
        a.image_path = format!("file://{pic_s}");
        let id = sh.notify(a);
        let cached = sh.img_path(id);
        assert_eq!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image, cached.to_string_lossy());
        assert!(cached.exists());

        let mut a = inn("fallback");
        a.image_data = Some(raw(1, 1, 4, 4, 1, vec![1, 2, 3, 255]));
        a.image_path = format!("file://{pic_s}");
        let id = sh.notify(a);
        assert_eq!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image, pic_s);
        assert!(!sh.img_path(id).exists());

        let mut a = inn("rel");
        a.image_path = "pic.png".into();
        let id = sh.notify(a);
        assert!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image.is_empty());

        let mut a = inn("miss");
        a.image_path = "/no/such/n9-notify-image.png".into();
        let id = sh.notify(a);
        assert!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image.is_empty());

        let dir = t.0.join("subdir");
        std::fs::create_dir_all(&dir).unwrap();
        let mut a = inn("dir");
        a.image_path = dir.to_str().unwrap().into();
        let id = sh.notify(a);
        assert!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image.is_empty());

        let big = t.0.join("big.bin");
        std::fs::File::create(&big).unwrap().set_len(MAX_IMAGE_BYTES as u64 + 1).unwrap();
        let mut a = inn("big");
        a.image_path = big.to_str().unwrap().into();
        let id = sh.notify(a);
        assert!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image.is_empty());

        let exact = t.0.join("exact.bin");
        std::fs::File::create(&exact).unwrap().set_len(MAX_IMAGE_BYTES as u64).unwrap();
        let exact_s = exact.to_str().unwrap().to_string();
        let mut a = inn("exact");
        a.image_path = format!("file://{exact_s}");
        let id = sh.notify(a);
        assert_eq!(sh.lock().items.iter().find(|n| n.id == id).unwrap().image, exact_s);
    }

    #[test]
    fn dnd_popup_except_break() {
        let t = tmp("dndp");
        let (sh, rx) = open(&t.0, None);
        sh.set_dnd(true);
        let id = sh.notify(inn("quiet"));
        let evs = drain(&rx);
        assert!(evs.contains(&Ev::Changed));
        assert!(!evs.iter().any(|e| matches!(e, Ev::Popup(_))), "{evs:?}");
        assert!(sh.lock().items.iter().any(|n| n.id == id));

        let mut call = inn("call");
        call.category = "x-n9.call.ring".into();
        let id = sh.notify(call);
        assert!(drain(&rx).contains(&Ev::Popup(id)));

        let mut inc = inn("in");
        inc.category = "call.incoming".into();
        let id = sh.notify(inc);
        assert!(drain(&rx).contains(&Ev::Popup(id)));

        let mut crit = inn("crit");
        crit.urgency = 2;
        let id = sh.notify(crit);
        assert!(drain(&rx).contains(&Ev::Popup(id)));
    }

    #[test]
    fn notify_signal_order() {
        let t = tmp("ord");
        let (sh, rx) = open(&t.0, None);
        let mut first = None;
        for i in 0..LIMIT {
            let id = sh.notify(inn(&format!("n{i}")));
            if first.is_none() {
                first = Some(id);
            }
            let _ = drain(&rx);
        }
        let id = sh.notify(inn("newest"));
        let evicted = first.unwrap();
        assert_eq!(drain(&rx), vec![Ev::Closed(evicted, R_UNDEFINED), Ev::Changed, Ev::Popup(id)]);
    }

    #[test]
    fn invoke_action_then_dismiss_unless_resident() {
        let t = tmp("inv");
        let (sh, rx) = open(&t.0, None);
        let mut a = inn("act");
        a.actions = vec!["reply".into(), "Ответить".into()];
        let id = sh.notify(a);
        let _ = drain(&rx);
        sh.invoke(id, "reply").unwrap();
        assert_eq!(
            drain(&rx),
            vec![Ev::Action(id, "reply".into()), Ev::Closed(id, R_DISMISSED), Ev::Changed]
        );
        assert!(sh.lock().items.iter().all(|n| n.id != id));

        let mut a = inn("res");
        a.actions = vec!["default".into(), "Ok".into()];
        a.resident = true;
        let id = sh.notify(a);
        let _ = drain(&rx);
        sh.invoke(id, "default").unwrap();
        assert_eq!(drain(&rx), vec![Ev::Action(id, "default".into())]);
        assert!(sh.lock().items.iter().any(|n| n.id == id));
    }

    #[test]
    fn fields_are_clamped() {
        let t = tmp("clamp");
        let (s, _rx) = open(&t.0, None);
        let mut a = inn(&"ы".repeat(2000));
        a.body = format!("{}{}", "<a".repeat(20_000), "щ".repeat(100_000));
        a.app_name = "n".repeat(5000);
        a.actions = (0..40).map(|i| if i % 2 == 0 { format!("k{i}") } else { "я".repeat(500) }).collect();
        let id = s.notify(a);
        let st = s.lock();
        let n = st.items.iter().find(|n| n.id == id).unwrap();
        assert!(n.summary.len() <= MAX_SUMMARY_BYTES && n.summary.chars().all(|c| c == 'ы'));
        assert!(n.body.len() <= MAX_BODY_BYTES);
        assert!(n.app_name.len() <= MAX_NAME_BYTES);
        assert_eq!(n.actions.len(), MAX_ACTIONS * 2);
        assert!(n.actions.iter().all(|x| x.len() <= MAX_ACTION_BYTES));
    }

    #[test]
    fn clamp_helpers() {
        assert_eq!(clamp_bytes("абв", 3), "а");
        assert_eq!(clamp_bytes("abc", 10), "abc");
        assert_eq!(clamp_bytes("абв", 1), "");
        assert_eq!(clamp_actions(vec!["".into(), "x".into(), "ok".into(), "Ok".into(), "tail".into()]), vec!["ok", "Ok"]);
    }

    #[test]
    fn markup_unclosed_lt_is_linear() {
        let t = std::time::Instant::now();
        let out = crate::markup::strip(&"<a".repeat(30_000));
        assert_eq!(out.len(), 60_000);
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn orphan_pngs_swept_on_start() {
        let t = tmp("sweep");
        let cache = t.0.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let (s, _rx) = open(&t.0, None);
        let mut a = inn("keep");
        a.image_data = Some(raw(1, 1, 4, 4, 8, vec![1, 2, 3, 255]));
        let keep = s.notify(a);
        drop(s);
        std::fs::write(cache.join("9999.png"), b"x").unwrap();
        std::fs::write(cache.join("notes.txt"), b"x").unwrap();
        let (_s2, _rx2) = open(&t.0, None);
        assert!(cache.join(format!("{keep}.png")).exists());
        assert!(!cache.join("9999.png").exists());
        assert!(cache.join("notes.txt").exists(), "чужие файлы не трогаем");
    }

    #[test]
    fn file_uri_percent_decoded() {
        let t = tmp("uri");
        let f = t.0.join("a b я.png");
        std::fs::write(&f, b"x").unwrap();
        let uri = format!("file://{}", t.0.to_str().unwrap().to_string() + "/a%20b%20%D1%8F.png");
        assert_eq!(resolve_image_path(&uri), f.to_str().unwrap());
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }

    #[test]
    fn feedback_slots_bounded() {
        let c = std::sync::atomic::AtomicUsize::new(0);
        assert!(feedback_acquire(&c, 2));
        assert!(feedback_acquire(&c, 2));
        assert!(!feedback_acquire(&c, 2));
        c.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        assert!(feedback_acquire(&c, 2));
    }

    #[test]
    fn hung_player_is_killed() {
        let mut ch = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        assert!(wait_or_kill(&mut ch, Duration::from_millis(150)));
        let mut ok = std::process::Command::new("true").spawn().unwrap();
        assert!(!wait_or_kill(&mut ok, Duration::from_secs(5)));
    }
}
