// Каталог стола: список, корзина Freedesktop, порядок ячеек, inotify.
// Подключается #[path] из ui.rs. xdg-open не вызывается. Пути только из аргументов.
use super::desk_types::{FolderColor, Node, SortKey};
use super::mime_open::{icon_for, mime_of};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const UNDO_MAX: usize = 8;

#[derive(Clone, Debug)]
struct Trashed {
    orig: PathBuf,
    trashed: PathBuf,
    info: PathBuf,
}

/// Откат. В стеке не больше UNDO_MAX, старые вытесняются.
#[derive(Clone, Debug)]
enum UndoOp {
    Trash { items: Vec<Trashed> },
    Rename { was: PathBuf, now: PathBuf },
    Created { paths: Vec<PathBuf> },
    Moved { pairs: Vec<(PathBuf, PathBuf)> },
    Color { path: PathBuf, prev: Option<Vec<u8>> },
}

#[derive(Clone, Debug)]
pub struct Desk {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    pub order: Vec<String>,
    pub clip: Vec<String>,
    pub clip_cut: bool,
    pub toast: String,
    undo: Vec<UndoOp>,
}

pub fn open_dir(path: &Path) -> Desk {
    let mut d = Desk {
        root: path.to_path_buf(),
        nodes: Vec::new(),
        order: Vec::new(),
        clip: Vec::new(),
        clip_cut: false,
        toast: String::new(),
        undo: Vec::new(),
    };
    reload(&mut d);
    d
}

pub fn reload(d: &mut Desk) {
    d.nodes = list_nodes(&d.root);
    let live: Vec<String> = d.nodes.iter().map(|n| n.key.clone()).collect();
    d.order = merge_order(&d.order, &live);
}

pub fn status_line(nodes: &[Node]) -> String {
    let mut dirs = 0u32;
    let mut files = 0u32;
    let mut bytes = 0u64;
    for n in nodes {
        if n.is_dir {
            dirs += 1;
        } else {
            files += 1;
            bytes = bytes.saturating_add(n.size);
        }
    }
    format!(
        "{}, {} ({})",
        count_phrase(dirs, "папка", "папки", "папок"),
        count_phrase(files, "файл", "файла", "файлов"),
        human_size(bytes)
    )
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 3] = ["КиБ", "МиБ", "ГиБ"];
    if bytes < 1024 {
        return format!("{bytes} Б");
    }
    let mut shift = 1u32;
    while shift < 3 && bytes >= (1u64 << (10 * (shift + 1))) {
        shift += 1;
    }
    let mut tenths = rounded_tenths(bytes, shift);
    // 1023,96 КиБ округляется до 1024,0 — это уже следующая единица.
    if tenths >= 10 * 1024 && shift < 3 {
        shift += 1;
        tenths = rounded_tenths(bytes, shift);
    }
    let whole = tenths / 10;
    let frac = tenths % 10;
    let unit = UNITS[(shift as usize) - 1];
    if frac == 0 {
        format!("{whole} {unit}")
    } else {
        format!("{whole},{frac} {unit}")
    }
}

fn rounded_tenths(bytes: u64, shift: u32) -> u64 {
    let div = 1u64 << (10 * shift);
    let half = div / 2;
    let q = bytes / div;
    let r = bytes % div;
    q * 10 + (r * 10 + half) / div
}

pub fn count_phrase(n: u32, one: &str, few: &str, many: &str) -> String {
    let word = match plural_kind(n) {
        1 => one,
        2 => few,
        _ => many,
    };
    format!("{n} {word}")
}

fn plural_kind(n: u32) -> u8 {
    let n100 = n % 100;
    if (11..15).contains(&n100) {
        return 0;
    }
    match n % 10 {
        1 => 1,
        2 | 3 | 4 => 2,
        _ => 0,
    }
}

pub fn sort_nodes(nodes: &mut [Node], key: SortKey, asc: bool) {
    nodes.sort_by(|a, b| {
        let mut ord = match key {
            SortKey::Name => Ordering::Equal,
            SortKey::Type => dir_rank(a).cmp(&dir_rank(b)).then_with(|| a.mime.cmp(&b.mime)),
            SortKey::Date => a.mtime.cmp(&b.mtime),
            SortKey::Size => size_key(a).cmp(&size_key(b)),
        };
        if ord == Ordering::Equal {
            ord = cmp_name(a, b);
        }
        if asc {
            ord
        } else {
            ord.reverse()
        }
    });
}

fn dir_rank(n: &Node) -> u8 {
    if n.is_dir {
        0
    } else {
        1
    }
}

fn size_key(n: &Node) -> u64 {
    if n.is_dir {
        u64::from(n.children)
    } else {
        n.size
    }
}

fn cmp_name(a: &Node, b: &Node) -> Ordering {
    let al = a.name.to_lowercase();
    let bl = b.name.to_lowercase();
    al.cmp(&bl).then_with(|| a.name.cmp(&b.name)).then_with(|| a.key.cmp(&b.key))
}

pub fn merge_order(saved: &[String], live: &[String]) -> Vec<String> {
    if saved.is_empty() {
        return live.to_vec();
    }
    let live_set: HashSet<&str> = live.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for key in saved {
        if live_set.contains(key.as_str()) && seen.insert(key.as_str()) {
            out.push(key.clone());
        }
    }
    for key in live {
        if seen.insert(key.as_str()) {
            out.push(key.clone());
        }
    }
    out
}

pub fn load_order(path: &Path) -> Vec<String> {
    let Ok(txt) = fs::read_to_string(path) else {
        return Vec::new();
    };
    txt.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

pub fn save_order(path: &Path, order: &[String]) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = fs::create_dir_all(parent);
    }
    let mut body = String::new();
    for key in order {
        body.push_str(key);
        body.push('\n');
    }
    let _ = fs::write(path, body);
}

#[derive(Clone, Debug)]
pub enum Cmd {
    Reload,
    Sort(SortKey),
    Trash(Vec<String>),
    Delete(Vec<String>),
    Rename { path: String, new_name: String },
    Duplicate(String),
    Mkdir(String),
    NewFile { name: String, body: String },
    Copy(Vec<String>),
    Cut(Vec<String>),
    Paste,
    Undo,
    SetColor { path: String, color: Option<FolderColor> },
}

pub fn exec(d: &mut Desk, trash_base: &Path, cmd: Cmd) -> Result<(), String> {
    match cmd {
        Cmd::Reload => {
            reload(d);
            d.toast = "Обновлено".into();
            Ok(())
        }
        Cmd::Sort(key) => {
            sort_nodes(&mut d.nodes, key, true);
            let keys: Vec<String> = d.nodes.iter().map(|n| n.key.clone()).collect();
            d.order = place_file_keys(&d.order, &keys);
            d.toast = "Отсортировано".into();
            Ok(())
        }
        Cmd::Trash(paths) => trash_many(d, trash_base, &paths),
        Cmd::Delete(paths) => delete_many(d, &paths),
        Cmd::Rename { path, new_name } => rename_cmd(d, &path, &new_name),
        Cmd::Duplicate(path) => duplicate_cmd(d, &path),
        Cmd::Mkdir(name) => mkdir_cmd(d, &name),
        Cmd::NewFile { name, body } => new_file_cmd(d, &name, &body),
        Cmd::Copy(paths) => clip_set(d, &paths, false),
        Cmd::Cut(paths) => clip_set(d, &paths, true),
        Cmd::Paste => paste_cmd(d),
        Cmd::Undo => undo(d),
        Cmd::SetColor { path, color } => set_color_cmd(d, &path, color),
    }
}

pub struct Watch {
    pub fd: i32,
}

pub fn arm_watch(path: &Path) -> Option<Watch> {
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let Ok(c_path) = CString::new(path_str(path)) else {
        unsafe { libc::close(fd) };
        return None;
    };
    let mask = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_CLOSE_WRITE
        | libc::IN_ATTRIB
        | libc::IN_ONLYDIR;
    let wd = unsafe { libc::inotify_add_watch(fd, c_path.as_ptr(), mask) };
    if wd < 0 {
        unsafe { libc::close(fd) };
        return None;
    }
    Some(Watch { fd })
}

impl Watch {
    pub fn changed(&mut self) -> bool {
        if self.fd < 0 {
            return false;
        }
        let mut buf = [0u8; 8192];
        let mut any = false;
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len()) };
            if n > 0 {
                any = true;
                continue;
            }
            if n == 0 {
                break;
            }
            let err = io::Error::last_os_error().raw_os_error();
            if err == Some(libc::EINTR) {
                continue;
            }
            // EAGAIN: очередь пуста. Остальные ошибки не паникуют.
            break;
        }
        any
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe { libc::close(self.fd) };
            self.fd = -1;
        }
    }
}

fn list_nodes(root: &Path) -> Vec<Node> {
    let Ok(rd) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for ent in rd.flatten() {
        let name_os = ent.file_name();
        let name_lossy = name_os.to_string_lossy();
        if hidden_name(&name_lossy) {
            continue;
        }
        let name = name_lossy.into_owned();
        let path = root.join(&name_os);
        let Some((is_dir, size, mtime)) = listed_meta(&path) else {
            continue;
        };
        let children = if is_dir { count_children(&path) } else { 0 };
        let color = read_color(&path);
        let mime = mime_of(&name, is_dir);
        let icon = icon_for(&name, is_dir, color);
        nodes.push(Node {
            key: file_key(&path),
            name,
            path: path_str(&path),
            is_dir,
            is_app: false,
            mime,
            icon,
            size,
            mtime,
            color,
            children,
        });
    }
    nodes
}

fn listed_meta(path: &Path) -> Option<(bool, u64, i64)> {
    match fs::metadata(path) {
        Ok(meta) => {
            let is_dir = meta.is_dir();
            let size = if is_dir { 0 } else { meta.len() };
            Some((is_dir, size, mtime_of(&meta)))
        }
        Err(_) => {
            let meta = fs::symlink_metadata(path).ok()?;
            Some((false, meta.len(), mtime_of(&meta)))
        }
    }
}

fn mtime_of(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn count_children(dir: &Path) -> u32 {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0u32;
    for ent in rd.flatten() {
        if hidden_name(&ent.file_name().to_string_lossy()) {
            continue;
        }
        n = n.saturating_add(1);
    }
    n
}

fn hidden_name(name: &str) -> bool {
    name.starts_with('.') || name.ends_with(".n9color")
}

fn read_color(path: &Path) -> Option<FolderColor> {
    let sc = sidecar_path(path)?;
    let txt = fs::read_to_string(sc).ok()?;
    let word = txt.split_whitespace().next()?;
    FolderColor::parse(word)
}

fn sidecar_path(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy();
    Some(path.with_file_name(format!("{name}.n9color")))
}

fn place_file_keys(order: &[String], sorted_files: &[String]) -> Vec<String> {
    let mut rest = sorted_files.iter();
    let mut out = Vec::new();
    for key in order {
        if key.starts_with("file:") {
            if let Some(next) = rest.next() {
                out.push(next.clone());
            }
        } else {
            out.push(key.clone());
        }
    }
    out.extend(rest.cloned());
    out
}

fn fail(d: &mut Desk, why: &str) -> Result<(), String> {
    let msg = format!("Не удалось: {why}");
    d.toast = msg.clone();
    Err(msg)
}

fn why_io(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "нет такого файла".into(),
        io::ErrorKind::AlreadyExists => "уже существует".into(),
        io::ErrorKind::PermissionDenied => "нет доступа".into(),
        _ => e.to_string(),
    }
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn file_key(path: &Path) -> String {
    format!("file:{}", path_str(path))
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn file_name_str(path: &Path) -> Result<String, String> {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "нет имени".into())
}

fn parent_dir(path: &Path) -> Result<PathBuf, String> {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => Ok(p.to_path_buf()),
        _ => Err("нет каталога".into()),
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("пустое имя".into());
    }
    if name.contains('/') || name.contains('\0') {
        return Err("в имени есть слэш".into());
    }
    if name == "." || name == ".." || name.starts_with('.') {
        return Err("имя не может начинаться с точки".into());
    }
    Ok(())
}

fn refuse_remove(root: &Path, path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || path == Path::new("/") || path == Path::new(".") || path == Path::new("..") {
        return Err("этот путь удалять нельзя".into());
    }
    if path == root {
        return Err("нельзя удалить открытый каталог".into());
    }
    Ok(())
}

fn push_undo(d: &mut Desk, op: UndoOp) {
    if d.undo.len() >= UNDO_MAX {
        d.undo.remove(0);
    }
    d.undo.push(op);
}

fn trash_many(d: &mut Desk, base: &Path, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return fail(d, "нечего удалять");
    }
    let mut done = Vec::new();
    for p in paths {
        let path = PathBuf::from(p);
        if let Err(e) = refuse_remove(&d.root, &path) {
            rollback_trash(&done);
            return fail(d, &e);
        }
        match trash_one(base, &path) {
            Ok(item) => done.push(item),
            Err(e) => {
                rollback_trash(&done);
                return fail(d, &e);
            }
        }
    }
    push_undo(d, UndoOp::Trash { items: done });
    reload(d);
    d.toast = "В корзине".into();
    Ok(())
}

fn trash_one(base: &Path, src: &Path) -> Result<Trashed, String> {
    if !path_exists(src) {
        return Err("нет такого файла".into());
    }
    let files = base.join("files");
    let info_dir = base.join("info");
    fs::create_dir_all(&files).map_err(|e| why_io(&e))?;
    fs::create_dir_all(&info_dir).map_err(|e| why_io(&e))?;
    let orig_name = file_name_str(src)?;
    let name = unique_both(&files, &info_dir, &orig_name);
    let dest = files.join(&name);
    let info = info_dir.join(format!("{name}.trashinfo"));
    let abs = absolute_str(src);
    move_path(src, &dest)?;
    let body = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", percent_encode(&abs), deletion_date());
    if let Err(e) = fs::write(&info, body) {
        let _ = move_path(&dest, src);
        return Err(why_io(&e));
    }
    Ok(Trashed { orig: src.to_path_buf(), trashed: dest, info })
}

fn unique_both(files: &Path, info: &Path, name: &str) -> String {
    let mut cand = name.to_string();
    let mut n = 2u32;
    loop {
        let file_free = !path_exists(&files.join(&cand));
        let info_free = !path_exists(&info.join(format!("{cand}.trashinfo")));
        if file_free && info_free {
            return cand;
        }
        cand = format!("{name} {n}");
        n += 1;
        if n > 100_000 {
            return format!("{name} {}", std::process::id());
        }
    }
}

fn absolute_str(path: &Path) -> String {
    if path.is_absolute() {
        return path_str(path);
    }
    match std::env::current_dir() {
        Ok(cwd) => path_str(&cwd.join(path)),
        Err(_) => path_str(path),
    }
}

/// Пробел — %20, не-ASCII и прочие байты — %XX. Слэш пути не кодируется.
fn percent_encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        if matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn deletion_date() -> String {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return "1970-01-01T00:00:00".into();
        }
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

fn rollback_trash(items: &[Trashed]) {
    for item in items.iter().rev() {
        let _ = restore_trash(item);
    }
}

fn restore_trash(item: &Trashed) -> Result<(), String> {
    if item.orig.parent().is_some_and(|parent| !parent.as_os_str().is_empty() && !parent.exists()) {
        return Err("нет каталога".into());
    }
    if path_exists(&item.orig) {
        return Err("уже существует".into());
    }
    move_path(&item.trashed, &item.orig)?;
    if path_exists(&item.info) {
        let _ = fs::remove_file(&item.info);
    }
    Ok(())
}

fn delete_many(d: &mut Desk, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return fail(d, "нечего удалять");
    }
    for p in paths {
        let path = PathBuf::from(p);
        if let Err(e) = refuse_remove(&d.root, &path) {
            return fail(d, &e);
        }
        if let Err(e) = delete_entry(&path) {
            return fail(d, &e);
        }
    }
    reload(d);
    d.toast = "Удалено".into();
    Ok(())
}

fn delete_entry(path: &Path) -> Result<(), String> {
    if !path_exists(path) {
        return Err("нет такого файла".into());
    }
    remove_all(path)?;
    if let Some(sc) = sidecar_path(path).filter(|sc| path_exists(sc)) {
        remove_all(&sc)?;
    }
    Ok(())
}

fn rename_cmd(d: &mut Desk, path: &str, new_name: &str) -> Result<(), String> {
    if let Err(e) = check_name(new_name) {
        return fail(d, &e);
    }
    let src = PathBuf::from(path);
    if !path_exists(&src) {
        return fail(d, "нет такого файла");
    }
    let parent = match parent_dir(&src) {
        Ok(p) => p,
        Err(e) => return fail(d, &e),
    };
    let dst = parent.join(new_name);
    if dst == src {
        d.toast = "Переименовано".into();
        return Ok(());
    }
    if path_exists(&dst) {
        return fail(d, "уже существует");
    }
    if let Err(e) = move_entry(&src, &dst) {
        return fail(d, &e);
    }
    let old_key = file_key(&src);
    let new_key = file_key(&dst);
    for key in &mut d.order {
        if *key == old_key {
            *key = new_key.clone();
        }
    }
    push_undo(d, UndoOp::Rename { was: src, now: dst });
    reload(d);
    d.toast = "Переименовано".into();
    Ok(())
}

fn duplicate_cmd(d: &mut Desk, path: &str) -> Result<(), String> {
    let src = PathBuf::from(path);
    if !path_exists(&src) {
        return fail(d, "нет такого файла");
    }
    let parent = match parent_dir(&src) {
        Ok(p) => p,
        Err(e) => return fail(d, &e),
    };
    let name = match file_name_str(&src) {
        Ok(n) => n,
        Err(e) => return fail(d, &e),
    };
    let is_dir = fs::metadata(&src).map(|m| m.is_dir()).unwrap_or(false);
    let new_name = duplicate_name(&parent, &name, is_dir);
    let dst = parent.join(&new_name);
    if let Err(e) = copy_entry(&src, &dst) {
        return fail(d, &e);
    }
    push_undo(d, UndoOp::Created { paths: vec![dst] });
    reload(d);
    d.toast = "Создана копия".into();
    Ok(())
}

fn duplicate_name(dir: &Path, name: &str, is_dir: bool) -> String {
    let (stem, ext) = if is_dir {
        (name.to_string(), None)
    } else {
        match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem.to_string(), Some(ext.to_string())),
            _ => (name.to_string(), None),
        }
    };
    for n in 1..100_000u32 {
        let mid = if n == 1 {
            format!("{stem} (копия)")
        } else {
            format!("{stem} (копия {n})")
        };
        let cand = match &ext {
            Some(ext) => format!("{mid}.{ext}"),
            None => mid,
        };
        if !path_exists(&dir.join(&cand)) {
            return cand;
        }
    }
    format!("{stem} (копия {})", std::process::id())
}

fn mkdir_cmd(d: &mut Desk, name: &str) -> Result<(), String> {
    if let Err(e) = check_name(name) {
        return fail(d, &e);
    }
    let dest = d.root.join(name);
    if path_exists(&dest) {
        return fail(d, "уже существует");
    }
    if let Err(e) = fs::create_dir(&dest) {
        return fail(d, &why_io(&e));
    }
    push_undo(d, UndoOp::Created { paths: vec![dest] });
    reload(d);
    d.toast = "Папка создана".into();
    Ok(())
}

fn new_file_cmd(d: &mut Desk, name: &str, body: &str) -> Result<(), String> {
    if let Err(e) = check_name(name) {
        return fail(d, &e);
    }
    let dest = d.root.join(name);
    if let Err(e) = write_new(&dest, body) {
        return fail(d, &e);
    }
    push_undo(d, UndoOp::Created { paths: vec![dest] });
    reload(d);
    d.toast = "Файл создан".into();
    Ok(())
}

fn write_new(path: &Path, body: &str) -> Result<(), String> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| why_io(&e))?;
    if let Err(e) = file.write_all(body.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(why_io(&e));
    }
    Ok(())
}

fn clip_set(d: &mut Desk, paths: &[String], cut: bool) -> Result<(), String> {
    if paths.is_empty() {
        return fail(d, if cut { "нечего вырезать" } else { "нечего копировать" });
    }
    d.clip = paths.iter().map(|p| absolutize(&d.root, p)).collect();
    d.clip_cut = cut;
    d.toast = if cut { "Вырезано" } else { "Скопировано" }.into();
    Ok(())
}

fn absolutize(root: &Path, raw: &str) -> String {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path_str(&path)
    } else {
        path_str(&root.join(path))
    }
}

fn paste_cmd(d: &mut Desk) -> Result<(), String> {
    if d.clip.is_empty() {
        return fail(d, "буфер пуст");
    }
    let cut = d.clip_cut;
    let sources: Vec<PathBuf> = d.clip.iter().map(|p| PathBuf::from(p.as_str())).collect();
    for src in &sources {
        if !path_exists(src) {
            return fail(d, "нет такого файла");
        }
    }
    if cut {
        let mut pairs = Vec::new();
        for src in &sources {
            let name = match file_name_str(src) {
                Ok(n) => n,
                Err(e) => {
                    rollback_moves(&pairs);
                    return fail(d, &e);
                }
            };
            let dest = paste_dest(&d.root, src, &name, true);
            if dest == *src {
                continue;
            }
            if nested_dir(src, &dest) {
                rollback_moves(&pairs);
                return fail(d, "нельзя переместить каталог внутрь себя");
            }
            if let Err(e) = move_entry(src, &dest) {
                rollback_moves(&pairs);
                return fail(d, &e);
            }
            pairs.push((dest, src.clone()));
        }
        if !pairs.is_empty() {
            push_undo(d, UndoOp::Moved { pairs });
        }
        d.clip.clear();
        d.clip_cut = false;
    } else {
        let mut created = Vec::new();
        for src in &sources {
            let name = match file_name_str(src) {
                Ok(n) => n,
                Err(e) => {
                    rollback_created(&created);
                    return fail(d, &e);
                }
            };
            let dest = paste_dest(&d.root, src, &name, false);
            if let Err(e) = copy_entry(src, &dest) {
                rollback_created(&created);
                return fail(d, &e);
            }
            created.push(dest);
        }
        if !created.is_empty() {
            push_undo(d, UndoOp::Created { paths: created });
        }
    }
    reload(d);
    d.toast = "Вставлено".into();
    Ok(())
}

fn paste_dest(root: &Path, src: &Path, name: &str, cut: bool) -> PathBuf {
    let direct = root.join(name);
    if cut && direct == src {
        return direct;
    }
    if !path_exists(&direct) {
        return direct;
    }
    root.join(unique_numbered(root, name))
}

fn unique_numbered(dir: &Path, name: &str) -> String {
    let mut n = 2u32;
    loop {
        let cand = format!("{name} {n}");
        if !path_exists(&dir.join(&cand)) {
            return cand;
        }
        n += 1;
        if n > 100_000 {
            return format!("{name} {}", std::process::id());
        }
    }
}

fn set_color_cmd(d: &mut Desk, path: &str, color: Option<FolderColor>) -> Result<(), String> {
    let path = PathBuf::from(path);
    if !path_exists(&path) {
        return fail(d, "нет такого файла");
    }
    let Some(sc) = sidecar_path(&path) else {
        return fail(d, "нет имени");
    };
    if fs::symlink_metadata(&sc).is_ok_and(|meta| !meta.is_file()) {
        return fail(d, "файл цвета занят");
    }
    let prev = fs::read(&sc).ok();
    let write = match color {
        Some(c) => fs::write(&sc, format!("{}\n", c.as_str())),
        None => {
            if path_exists(&sc) {
                fs::remove_file(&sc)
            } else {
                Ok(())
            }
        }
    };
    if let Err(e) = write {
        return fail(d, &why_io(&e));
    }
    push_undo(d, UndoOp::Color { path, prev });
    reload(d);
    d.toast = "Цвет изменён".into();
    Ok(())
}

fn undo(d: &mut Desk) -> Result<(), String> {
    let Some(op) = d.undo.pop() else {
        return fail(d, "нечего отменять");
    };
    match undo_op(op) {
        Ok(()) => {
            reload(d);
            d.toast = "Отменено".into();
            Ok(())
        }
        Err((rest, why)) => {
            if let Some(rest) = rest {
                d.undo.push(rest);
            }
            fail(d, &why)
        }
    }
}

fn undo_op(op: UndoOp) -> Result<(), (Option<UndoOp>, String)> {
    match op {
        UndoOp::Trash { mut items } => {
            while let Some(item) = items.pop() {
                if let Err(e) = restore_trash(&item) {
                    items.push(item);
                    return Err((Some(UndoOp::Trash { items }), e));
                }
            }
            Ok(())
        }
        UndoOp::Rename { was, now } => match move_entry(&now, &was) {
            Ok(()) => Ok(()),
            Err(e) => Err((Some(UndoOp::Rename { was, now }), e)),
        },
        UndoOp::Created { mut paths } => {
            while let Some(path) = paths.pop() {
                if let Err(e) = remove_created(&path) {
                    paths.push(path);
                    return Err((Some(UndoOp::Created { paths }), e));
                }
            }
            Ok(())
        }
        UndoOp::Moved { mut pairs } => {
            while let Some((now, was)) = pairs.pop() {
                if let Err(e) = move_entry(&now, &was) {
                    pairs.push((now, was));
                    return Err((Some(UndoOp::Moved { pairs }), e));
                }
            }
            Ok(())
        }
        UndoOp::Color { path, prev } => match restore_color(&path, &prev) {
            Ok(()) => Ok(()),
            Err(e) => Err((Some(UndoOp::Color { path, prev }), e)),
        },
    }
}

fn remove_created(path: &Path) -> Result<(), String> {
    remove_all(path)?;
    if let Some(sc) = sidecar_path(path).filter(|sc| path_exists(sc)) {
        remove_all(&sc)?;
    }
    Ok(())
}

fn restore_color(path: &Path, prev: &Option<Vec<u8>>) -> Result<(), String> {
    let Some(sc) = sidecar_path(path) else {
        return Err("нет имени".into());
    };
    match prev {
        Some(bytes) => fs::write(&sc, bytes).map_err(|e| why_io(&e)),
        None => {
            if path_exists(&sc) {
                fs::remove_file(&sc).map_err(|e| why_io(&e))
            } else {
                Ok(())
            }
        }
    }
}

fn rollback_created(paths: &[PathBuf]) {
    for path in paths.iter().rev() {
        let _ = remove_created(path);
    }
}

fn rollback_moves(pairs: &[(PathBuf, PathBuf)]) {
    for (now, was) in pairs.iter().rev() {
        let _ = move_entry(now, was);
    }
}

fn move_entry(src: &Path, dst: &Path) -> Result<(), String> {
    if src == dst {
        return Ok(());
    }
    move_path(src, dst)?;
    if let Err(e) = move_sidecar(src, dst) {
        let _ = move_path(dst, src);
        return Err(e);
    }
    Ok(())
}

fn move_sidecar(from: &Path, to: &Path) -> Result<(), String> {
    let Some(src) = sidecar_path(from) else {
        return Ok(());
    };
    if !path_exists(&src) {
        return Ok(());
    }
    let Some(dst) = sidecar_path(to) else {
        return Ok(());
    };
    if path_exists(&dst) && src != dst {
        return Err("уже есть файл цвета".into());
    }
    move_path(&src, &dst)
}

fn copy_entry(src: &Path, dst: &Path) -> Result<(), String> {
    if nested_dir(src, dst) {
        return Err("нельзя скопировать каталог внутрь себя".into());
    }
    copy_rec(src, dst)?;
    if let Err(e) = copy_sidecar(src, dst) {
        let _ = remove_all(dst);
        return Err(e);
    }
    Ok(())
}

fn copy_sidecar(src: &Path, dst: &Path) -> Result<(), String> {
    let Some(from) = sidecar_path(src) else {
        return Ok(());
    };
    if !path_exists(&from) {
        return Ok(());
    }
    let Some(to) = sidecar_path(dst) else {
        return Ok(());
    };
    copy_rec(&from, &to)
}

fn nested_dir(src: &Path, dst: &Path) -> bool {
    if !fs::symlink_metadata(src).map(|m| m.is_dir()).unwrap_or(false) {
        return false;
    }
    dst.starts_with(src)
}

/// rename, а при EXDEV — копия и удаление источника. Каталог копируется целиком.
fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if src == dst {
        return Ok(());
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            copy_rec(src, dst)?;
            remove_all(src)?;
            Ok(())
        }
        Err(e) => Err(why_io(&e)),
    }
}

fn copy_rec(src: &Path, dst: &Path) -> Result<(), String> {
    let mut seen = HashSet::new();
    copy_rec_seen(src, dst, &mut seen)
}

fn copy_rec_seen(src: &Path, dst: &Path, seen: &mut HashSet<(u64, u64)>) -> Result<(), String> {
    let meta = fs::symlink_metadata(src).map_err(|e| why_io(&e))?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src).map_err(|e| why_io(&e))?;
        std::os::unix::fs::symlink(&target, dst).map_err(|e| why_io(&e))?;
        return Ok(());
    }
    if meta.is_dir() {
        let id = (meta.dev(), meta.ino());
        if !seen.insert(id) {
            return Ok(());
        }
        fs::create_dir(dst).map_err(|e| why_io(&e))?;
        let rd = fs::read_dir(src).map_err(|e| why_io(&e))?;
        for ent in rd {
            let ent = ent.map_err(|e| why_io(&e))?;
            copy_rec_seen(&ent.path(), &dst.join(ent.file_name()), seen)?;
        }
        return Ok(());
    }
    fs::copy(src, dst).map(|_| ()).map_err(|e| why_io(&e))
}

fn remove_all(path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(why_io(&e)),
    };
    let result = if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    result.map_err(|e| why_io(&e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering as AtomOrder};

    struct Tmp(PathBuf);

    impl Tmp {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, AtomOrder::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!("n9desk-{}-{}-{}", std::process::id(), n, nanos));
            fs::create_dir_all(&path).unwrap();
            Tmp(path)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(nodes: &[Node]) -> Vec<&str> {
        nodes.iter().map(|n| n.name.as_str()).collect()
    }

    fn node(name: &str, is_dir: bool, mime: &str, size: u64, mtime: i64, children: u32) -> Node {
        Node {
            key: format!("file:/{name}"),
            name: name.to_string(),
            path: format!("/{name}"),
            is_dir,
            is_app: false,
            mime: mime.to_string(),
            icon: String::new(),
            size,
            mtime,
            color: None,
            children,
        }
    }

    #[test]
    fn human_size_and_plurals() {
        assert_eq!(human_size(0), "0 Б");
        assert_eq!(human_size(290), "290 Б");
        assert_eq!(human_size(2150), "2,1 КиБ");
        assert_eq!(human_size(28365), "27,7 КиБ");
        assert_eq!(human_size(1024), "1 КиБ");
        assert_eq!(human_size(1_048_575), "1 МиБ");
        assert_eq!(human_size(1024 * 1024), "1 МиБ");
        assert_eq!(human_size(1024 * 1024 * 1024), "1 ГиБ");
        assert_eq!(count_phrase(0, "объект", "объекта", "объектов"), "0 объектов");
        assert_eq!(count_phrase(1, "объект", "объекта", "объектов"), "1 объект");
        assert_eq!(count_phrase(2, "объект", "объекта", "объектов"), "2 объекта");
        assert_eq!(count_phrase(5, "объект", "объекта", "объектов"), "5 объектов");
        assert_eq!(count_phrase(1, "папка", "папки", "папок"), "1 папка");
        assert_eq!(count_phrase(2, "папка", "папки", "папок"), "2 папки");
        assert_eq!(count_phrase(5, "папка", "папки", "папок"), "5 папок");
        assert_eq!(count_phrase(11, "папка", "папки", "папок"), "11 папок");
        assert_eq!(count_phrase(21, "папка", "папки", "папок"), "21 папка");
        assert_eq!(count_phrase(22, "файл", "файла", "файлов"), "22 файла");
        assert_eq!(count_phrase(111, "папка", "папки", "папок"), "111 папок");
        assert_eq!(percent_encode("/home/a b"), "/home/a%20b");
        assert_eq!(percent_encode("й"), "%D0%B9");
    }

    #[test]
    fn empty_and_status_line() {
        let t = Tmp::new();
        let desk = t.0.join("d");
        fs::create_dir(&desk).unwrap();
        let empty = open_dir(&desk);
        assert!(empty.nodes.is_empty());
        assert!(empty.order.is_empty());
        assert_eq!(status_line(&empty.nodes), "0 папок, 0 файлов (0 Б)");

        fs::create_dir(desk.join("d1")).unwrap();
        fs::write(desk.join("d1/a"), vec![1u8; 100_000]).unwrap();
        fs::write(desk.join("d1/b"), b"z").unwrap();
        fs::write(desk.join("d1/.c"), b"hid").unwrap();
        fs::create_dir(desk.join("d2")).unwrap();
        fs::write(desk.join(".secret"), b"no").unwrap();
        fs::write(desk.join("f.bin"), vec![7u8; 2150]).unwrap();
        let d = open_dir(&desk);
        assert_eq!(status_line(&d.nodes), "2 папки, 1 файл (2,1 КиБ)");
        assert!(d.nodes.iter().all(|n| n.name != ".secret" && !n.name.ends_with(".n9color")));
        let d1 = d.nodes.iter().find(|n| n.name == "d1").unwrap();
        assert!(d1.is_dir);
        assert_eq!(d1.size, 0);
        assert_eq!(d1.children, 2);
        assert!(!d1.is_app);
        assert_eq!(d1.mime, "inode/directory");
        let f = d.nodes.iter().find(|n| n.name == "f.bin").unwrap();
        assert_eq!(f.size, 2150);
        assert!(!f.is_dir);
        assert!(f.key.starts_with("file:"));
    }

    #[test]
    fn trash_and_undo() {
        let t = Tmp::new();
        let desk = t.0.join("d");
        let trash = t.0.join("trash");
        fs::create_dir(&desk).unwrap();
        fs::write(desk.join("a b.txt"), b"hello").unwrap();
        let mut d = open_dir(&desk);
        let src = path_str(&desk.join("a b.txt"));
        exec(&mut d, &trash, Cmd::Trash(vec![src])).unwrap();
        assert_eq!(d.toast, "В корзине");
        assert!(!desk.join("a b.txt").exists());
        assert!(trash.join("files").join("a b.txt").is_file());
        let info = fs::read_to_string(trash.join("info").join("a b.txt.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\n"), "{info}");
        assert!(info.contains("Path="));
        assert!(info.contains("%20"));
        assert!(info.contains("DeletionDate="));
        let date = info.lines().find(|l| l.starts_with("DeletionDate=")).unwrap();
        let v = &date["DeletionDate=".len()..];
        assert_eq!(v.len(), 19, "{v}");
        assert_eq!(&v[4..5], "-");
        assert_eq!(&v[10..11], "T");
        exec(&mut d, &trash, Cmd::Undo).unwrap();
        assert_eq!(d.toast, "Отменено");
        assert_eq!(fs::read(desk.join("a b.txt")).unwrap(), b"hello");
        assert!(!trash.join("files").join("a b.txt").exists());
    }

    #[test]
    fn rename_rejects_slash_and_empty() {
        let t = Tmp::new();
        let desk = t.0.join("d");
        let trash = t.0.join("t");
        fs::create_dir(&desk).unwrap();
        fs::write(desk.join("a.txt"), b"x").unwrap();
        let mut d = open_dir(&desk);
        let src = path_str(&desk.join("a.txt"));
        assert!(exec(&mut d, &trash, Cmd::Rename { path: src.clone(), new_name: "a/b".into() }).is_err());
        assert!(d.toast.starts_with("Не удалось"));
        assert!(exec(&mut d, &trash, Cmd::Rename { path: src.clone(), new_name: String::new() }).is_err());
        assert!(exec(&mut d, &trash, Cmd::Rename { path: src.clone(), new_name: ".hid".into() }).is_err());
        assert!(exec(&mut d, &trash, Cmd::Rename { path: src.clone(), new_name: ".".into() }).is_err());
        assert_eq!(fs::read(desk.join("a.txt")).unwrap(), b"x");
        exec(&mut d, &trash, Cmd::Rename { path: src, new_name: "b.txt".into() }).unwrap();
        assert_eq!(d.toast, "Переименовано");
        assert!(!desk.join("a.txt").exists());
        assert_eq!(fs::read(desk.join("b.txt")).unwrap(), b"x");
        exec(&mut d, &trash, Cmd::Undo).unwrap();
        assert_eq!(fs::read(desk.join("a.txt")).unwrap(), b"x");
        assert!(!desk.join("b.txt").exists());
    }

    #[test]
    fn duplicate_keeps_original() {
        let t = Tmp::new();
        let desk = t.0.join("d");
        let trash = t.0.join("t");
        fs::create_dir(&desk).unwrap();
        fs::write(desk.join("note.txt"), b"abc").unwrap();
        fs::create_dir(desk.join("my.dir")).unwrap();
        fs::write(desk.join("my.dir/x"), b"1").unwrap();
        let mut d = open_dir(&desk);
        exec(&mut d, &trash, Cmd::Duplicate(path_str(&desk.join("note.txt")))).unwrap();
        assert_eq!(fs::read(desk.join("note.txt")).unwrap(), b"abc");
        assert_eq!(fs::read(desk.join("note (копия).txt")).unwrap(), b"abc");
        exec(&mut d, &trash, Cmd::Duplicate(path_str(&desk.join("note.txt")))).unwrap();
        assert!(desk.join("note (копия 2).txt").is_file());
        assert_eq!(fs::read(desk.join("note.txt")).unwrap(), b"abc");
        exec(&mut d, &trash, Cmd::Duplicate(path_str(&desk.join("my.dir")))).unwrap();
        assert_eq!(fs::read(desk.join("my.dir/x")).unwrap(), b"1");
        assert_eq!(fs::read(desk.join("my.dir (копия)/x")).unwrap(), b"1");
    }

    #[test]
    fn merge_order_drops_missing() {
        let saved = vec!["file:/a".to_string(), "file:/gone".to_string(), "app:ff".to_string()];
        let live = vec!["file:/new".to_string(), "file:/a".to_string(), "app:ff".to_string()];
        assert_eq!(
            merge_order(&saved, &live),
            vec!["file:/a".to_string(), "app:ff".to_string(), "file:/new".to_string()]
        );
        assert_eq!(merge_order(&[], &live), live);
    }

    #[test]
    fn order_roundtrip() {
        let t = Tmp::new();
        let path = t.0.join("nested/order.txt");
        save_order(&path, &["file:/a".to_string(), "app:b".to_string()]);
        assert_eq!(load_order(&path), vec!["file:/a".to_string(), "app:b".to_string()]);
        fs::write(&path, "# hi\n\nfile:/a\n  \napp:b\n").unwrap();
        assert_eq!(load_order(&path), vec!["file:/a".to_string(), "app:b".to_string()]);
        assert!(load_order(&t.0.join("missing")).is_empty());
        assert!(load_order(&t.0).is_empty());
    }

    #[test]
    fn watch_sees_create() {
        let t = Tmp::new();
        let dir = t.0.join("w");
        fs::create_dir(&dir).unwrap();
        let Some(mut w) = arm_watch(&dir) else {
            return;
        };
        assert!(!w.changed());
        fs::write(dir.join("z.txt"), b"1").unwrap();
        let mut saw = false;
        for _ in 0..20 {
            if w.changed() {
                saw = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(saw);
    }

    #[test]
    fn sort_by_name() {
        let mut nodes = vec![
            node("b.txt", false, "text/plain", 1, 0, 0),
            node("A.txt", false, "text/plain", 1, 0, 0),
            node("c.txt", false, "text/plain", 1, 0, 0),
        ];
        sort_nodes(&mut nodes, SortKey::Name, true);
        assert_eq!(names(&nodes), ["A.txt", "b.txt", "c.txt"]);
        sort_nodes(&mut nodes, SortKey::Name, false);
        assert_eq!(names(&nodes), ["c.txt", "b.txt", "A.txt"]);

        let mut typed = vec![
            node("b.txt", false, "text/plain", 10, 5, 0),
            node("a-dir", true, "inode/directory", 0, 9, 3),
            node("c.txt", false, "application/zip", 2, 1, 0),
        ];
        sort_nodes(&mut typed, SortKey::Type, true);
        assert_eq!(names(&typed), ["a-dir", "c.txt", "b.txt"]);
        sort_nodes(&mut typed, SortKey::Type, false);
        assert_eq!(names(&typed), ["b.txt", "c.txt", "a-dir"]);
        sort_nodes(&mut typed, SortKey::Size, true);
        assert_eq!(names(&typed), ["c.txt", "a-dir", "b.txt"]);
        sort_nodes(&mut typed, SortKey::Date, false);
        assert_eq!(names(&typed), ["a-dir", "b.txt", "c.txt"]);

        let t = Tmp::new();
        let desk = t.0.join("d");
        fs::create_dir(&desk).unwrap();
        fs::write(desk.join("b.txt"), b"1").unwrap();
        fs::write(desk.join("A.txt"), b"1").unwrap();
        fs::write(desk.join("c.txt"), b"1").unwrap();
        let mut d = open_dir(&desk);
        let mut order = vec!["app:firefox".to_string()];
        order.extend(d.order.iter().cloned());
        order.push("app:clock".into());
        d.order = order;
        d.nodes.reverse();
        exec(&mut d, &t.0, Cmd::Sort(SortKey::Name)).unwrap();
        assert_eq!(names(&d.nodes), ["A.txt", "b.txt", "c.txt"]);
        assert_eq!(d.order.first().map(String::as_str), Some("app:firefox"));
        assert_eq!(d.order.last().map(String::as_str), Some("app:clock"));
        let files: Vec<_> = d.order.iter().filter(|k| k.starts_with("file:")).cloned().collect();
        let keys: Vec<_> = d.nodes.iter().map(|n| n.key.clone()).collect();
        assert_eq!(files, keys);
        assert_eq!(d.nodes.iter().find(|n| n.name == "A.txt").unwrap().mime, "text/plain");
    }

    #[test]
    fn undo_stack_cap() {
        let t = Tmp::new();
        let desk = t.0.join("d");
        fs::create_dir(&desk).unwrap();
        let mut d = open_dir(&desk);
        for i in 1..=9 {
            exec(&mut d, &t.0, Cmd::Mkdir(format!("p{i}"))).unwrap();
        }
        for _ in 0..8 {
            exec(&mut d, &t.0, Cmd::Undo).unwrap();
        }
        assert!(desk.join("p1").is_dir());
        assert!(!desk.join("p2").exists());
        assert!(!desk.join("p9").exists());
        assert!(exec(&mut d, &t.0, Cmd::Undo).is_err());
        assert!(d.toast.starts_with("Не удалось"));
    }

    #[test]
    fn paste_color_and_new() {
        let t = Tmp::new();
        let desk = t.0.join("d");
        let other = t.0.join("o");
        let trash = t.0.join("t");
        fs::create_dir_all(&other).unwrap();
        fs::create_dir(&desk).unwrap();
        fs::write(other.join("q.txt"), b"qq").unwrap();
        fs::create_dir(desk.join("Pics")).unwrap();
        let mut d = open_dir(&desk);
        assert!(exec(&mut d, &trash, Cmd::Paste).is_err());
        assert!(d.toast.starts_with("Не удалось"));
        exec(&mut d, &trash, Cmd::Copy(vec![path_str(&other.join("q.txt"))])).unwrap();
        assert!(!d.clip_cut);
        exec(&mut d, &trash, Cmd::Paste).unwrap();
        assert_eq!(fs::read(desk.join("q.txt")).unwrap(), b"qq");
        assert_eq!(fs::read(other.join("q.txt")).unwrap(), b"qq");
        exec(&mut d, &trash, Cmd::Paste).unwrap();
        assert_eq!(fs::read(desk.join("q.txt 2")).unwrap(), b"qq");
        assert_eq!(fs::read(desk.join("q.txt")).unwrap(), b"qq");

        fs::write(other.join("m.txt"), b"mm").unwrap();
        exec(&mut d, &trash, Cmd::Cut(vec![path_str(&other.join("m.txt"))])).unwrap();
        assert!(d.clip_cut);
        exec(&mut d, &trash, Cmd::Paste).unwrap();
        assert!(!other.join("m.txt").exists());
        assert_eq!(fs::read(desk.join("m.txt")).unwrap(), b"mm");
        exec(&mut d, &trash, Cmd::Undo).unwrap();
        assert_eq!(fs::read(other.join("m.txt")).unwrap(), b"mm");
        assert!(!desk.join("m.txt").exists());

        let pics = path_str(&desk.join("Pics"));
        exec(&mut d, &trash, Cmd::SetColor { path: pics, color: Some(FolderColor::Blue) }).unwrap();
        let n = d.nodes.iter().find(|n| n.name == "Pics").unwrap();
        assert_eq!(n.color, Some(FolderColor::Blue));
        assert!(n.icon.contains("blue"));
        assert!(d.nodes.iter().all(|n| !n.name.ends_with(".n9color")));
        assert_eq!(fs::read_to_string(desk.join("Pics.n9color")).unwrap().trim(), "blue");
        exec(&mut d, &trash, Cmd::NewFile { name: "hi.txt".into(), body: "привет".into() }).unwrap();
        assert_eq!(fs::read(desk.join("hi.txt")).unwrap(), "привет".as_bytes());
        exec(&mut d, &trash, Cmd::Delete(vec![path_str(&desk.join("hi.txt"))])).unwrap();
        assert!(!desk.join("hi.txt").exists());
    }
}
