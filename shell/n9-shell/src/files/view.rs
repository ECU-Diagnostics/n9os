// Состояние виджета и ввод: сетка/компактно/дерево, выделение, жесты, масштаб, прокрутка, наблюдение за папкой.
use super::layout::{self, Geo, Mode};
use super::model::{self, Entry, IconRes, Kind, ListErr, ListResult};
use super::thumb::Thumbs;
use super::watch::Watcher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

pub const LONG_PRESS_MS: u64 = 400;
pub const TOUCH_SLOP: f32 = 8.0;
const DOUBLE_MS: u64 = 400;
const ZOOM_SETTLE_MS: u64 = 220;
const INDICATOR_MS: u64 = 700;
pub const INDENT: f32 = 20.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    A,
    C,
    X,
    V,
    Z,
    N,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Esc,
    Delete,
    F2,
    Plus,
    Minus,
    Zero,
    Space,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Cut,
    Paste,
    Undo,
    Delete,
    Rename,
    Properties,
    NewFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextSource {
    Touch,
    Mouse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextTarget {
    /// Пустое место виджета (меню «Создать / Вставить / Обновить…»).
    Empty,
    /// Один или несколько выбранных элементов.
    Items,
}

#[derive(Clone, Debug)]
pub struct ContextRequest {
    /// Точка в координатах поверхности (dp) — куда ставить меню.
    pub x: f32,
    pub y: f32,
    pub target: ContextTarget,
    /// Выбранные элементы (для Items; для Empty пусто).
    pub items: Vec<PathBuf>,
    /// Каталог, в котором показаны элементы (корень виджета).
    pub dir: PathBuf,
    pub source: ContextSource,
}

#[derive(Clone, Debug)]
pub enum Out {
    /// Двойное касание/клик/Enter. Если включён автозапуск (по умолчанию), виджет уже запустил приложение/файл.
    Open(PathBuf),
    Context(ContextRequest),
    Selection(Vec<PathBuf>),
    Shortcut(Shortcut, Vec<PathBuf>),
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// Рисуется поверх обоев: подписи белые с тенью.
    pub on_wallpaper: bool,
    pub dark: bool,
}

pub(super) enum Listing {
    Loading,
    Ready(Vec<Entry>),
    Failed(ListErr),
}

pub(super) struct Item {
    pub e: Entry,
    pub depth: u16,
    pub open: bool,
}

enum G {
    Idle,
    Touch { id: i32, x0: f32, y0: f32, t0: u64, item: Option<usize>, long: bool, moved: bool, last_y: f32, last_t: u64 },
    Pinch { a: i32, b: i32, d0: f32, z0: f32 },
    Mouse { x0: f32, y0: f32, item: Option<usize>, moved: bool, mods: Mods },
    Band { cx0: f32, cy0: f32, x1: f32, y1: f32, base: BTreeSet<PathBuf> },
}

pub struct FilesView {
    pub(super) rect: [f32; 4],
    pub(super) root: PathBuf,
    pub(super) mode: Mode,
    pub(super) zoom: f32,
    zoom_target: Option<f32>,
    zoom_settle_at: Option<u64>,
    pub(super) indicator_until: u64,
    pub(super) scroll: f32,
    vel: f32,
    last_tick: u64,
    pub(super) listings: HashMap<PathBuf, Listing>,
    pub(super) expanded: BTreeSet<PathBuf>,
    pub(super) items: Vec<Item>,
    pub(super) sel: BTreeSet<PathBuf>,
    anchor: Option<PathBuf>,
    focus: Option<PathBuf>,
    pub(super) hover: Option<usize>,
    pub(super) pressed: Option<usize>,
    g: G,
    touches: Vec<(i32, f32, f32)>,
    last_tap: Option<(PathBuf, u64)>,
    pub(super) style: Style,
    pub(super) thumbs: Thumbs,
    watcher: Option<Watcher>,
    scan_tx: Sender<(PathBuf, bool)>,
    scan_out: Arc<Mutex<Vec<(PathBuf, ListResult)>>>,
    show_hidden: bool,
    out: Vec<Out>,
    auto_open: bool,
    pub(super) dirty: bool,
    pub(super) band: Option<[f32; 4]>,
    pub(super) scale: f32,
}

impl FilesView {
    pub fn new(waker: Arc<dyn Fn() + Send + Sync>) -> FilesView {
        Self::with_root(model::desktop_dir(), waker)
    }

    pub fn with_root(root: PathBuf, waker: Arc<dyn Fn() + Send + Sync>) -> FilesView {
        let (tx, rx) = channel::<(PathBuf, bool)>();
        let scan_out: Arc<Mutex<Vec<(PathBuf, ListResult)>>> = Arc::new(Mutex::new(vec![]));
        let (o2, w2) = (scan_out.clone(), waker.clone());
        let _ = std::thread::Builder::new().name("n9-files-scan".into()).spawn(move || {
            let icons = IconRes::new(&crate::root());
            while let Ok((dir, hidden)) = rx.recv() {
                let r = model::scan(&dir, hidden, &icons);
                o2.lock().unwrap().push((dir, r));
                w2();
            }
        });
        let mut v = FilesView {
            rect: [0.0, 0.0, 393.0, 816.0],
            root: root.clone(),
            mode: Mode::Icons,
            zoom: layout::ZOOM_DEFAULT,
            zoom_target: None,
            zoom_settle_at: None,
            indicator_until: 0,
            scroll: 0.0,
            vel: 0.0,
            last_tick: 0,
            listings: HashMap::new(),
            expanded: BTreeSet::new(),
            items: vec![],
            sel: BTreeSet::new(),
            anchor: None,
            focus: None,
            hover: None,
            pressed: None,
            g: G::Idle,
            touches: vec![],
            last_tap: None,
            style: Style { on_wallpaper: false, dark: false },
            thumbs: Thumbs::new(12 << 20, waker.clone()),
            watcher: Watcher::new(waker),
            scan_tx: tx,
            scan_out,
            show_hidden: false,
            out: vec![],
            auto_open: true,
            dirty: true,
            band: None,
            scale: 2.75,
        };
        v.request_scan(&root);
        v.sync_watch();
        v
    }

    // ---------- настройки ----------

    pub fn set_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if self.rect != [x, y, w, h] {
            self.rect = [x, y, w, h];
            self.clamp_scroll();
            self.dirty = true;
        }
    }
    pub fn set_style(&mut self, s: Style) {
        self.style = s;
        self.dirty = true;
    }
    pub fn set_auto_open(&mut self, on: bool) {
        self.auto_open = on;
    }
    pub fn set_root(&mut self, dir: PathBuf) {
        if dir == self.root {
            return;
        }
        self.root = dir.clone();
        self.listings.clear();
        self.expanded.clear();
        self.items.clear();
        self.sel.clear();
        self.scroll = 0.0;
        self.request_scan(&dir);
        self.sync_watch();
        self.dirty = true;
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn set_mode(&mut self, m: Mode) {
        if m != self.mode {
            self.mode = m;
            self.rebuild();
            self.dirty = true;
        }
    }
    pub fn zoom(&self) -> f32 {
        self.zoom
    }
    pub fn set_zoom(&mut self, z: f32) {
        self.zoom = layout::clamp_zoom(z);
        self.zoom_target = None;
        self.clamp_scroll();
        self.dirty = true;
    }
    pub fn set_show_hidden(&mut self, on: bool) {
        if on != self.show_hidden {
            self.show_hidden = on;
            self.refresh();
        }
    }
    pub fn set_thumb_limit(&mut self, bytes: usize) {
        self.thumbs.set_limit(bytes);
    }

    pub fn refresh(&mut self) {
        let dirs: Vec<PathBuf> = std::iter::once(self.root.clone()).chain(self.expanded.iter().cloned()).collect();
        for d in dirs {
            self.request_scan(&d);
        }
    }

    // ---------- выбор (API для меню) ----------

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.sel.iter().cloned().collect()
    }
    pub fn select_all(&mut self) {
        let all: BTreeSet<PathBuf> = self.items.iter().map(|i| i.e.path.clone()).collect();
        self.set_sel(all);
    }
    pub fn clear_selection(&mut self) {
        self.set_sel(BTreeSet::new());
    }
    pub fn select_only(&mut self, p: &Path) {
        if self.items.iter().any(|i| i.e.path == p) {
            self.set_sel(std::iter::once(p.to_path_buf()).collect());
            self.anchor = Some(p.to_path_buf());
            self.focus = Some(p.to_path_buf());
        }
    }
    pub fn entry_count(&self) -> usize {
        self.items.len()
    }

    /// «10 папок, 3 файла (27,7 КиБ)» по корню.
    pub fn summary(&self) -> String {
        let Some(Listing::Ready(v)) = self.listings.get(&self.root) else { return String::new() };
        let dirs = v.iter().filter(|e| e.kind == Kind::Dir).count();
        let files = v.len() - dirs;
        let size: u64 = v.iter().filter(|e| e.kind != Kind::Dir).map(|e| e.size).sum();
        let pl = |n: usize, a: &str, b: &str, c: &str| {
            let (m10, m100) = (n % 10, n % 100);
            let w = if m10 == 1 && m100 != 11 { a } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) { b } else { c };
            format!("{n} {w}")
        };
        let mut parts = vec![];
        if dirs > 0 {
            parts.push(pl(dirs, "папка", "папки", "папок"));
        }
        if files > 0 {
            parts.push(format!("{} ({})", pl(files, "файл", "файла", "файлов"), model::human_size(size)));
        }
        parts.join(", ")
    }

    // ---------- вывод ----------

    pub fn drain_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }
    pub fn needs_redraw(&self) -> bool {
        self.dirty || self.wants_frame()
    }
    /// Идёт анимация (инерция/доводка масштаба) — нужны кадры подряд.
    pub fn wants_frame(&self) -> bool {
        self.vel != 0.0 || self.zoom_target.is_some()
    }
    /// Абсолютное время (мс) ближайшего таймера или None, если виджет в покое.
    pub fn next_timer(&self) -> Option<u64> {
        let mut t: Option<u64> = None;
        let mut m = |v: u64| t = Some(t.map_or(v, |c| c.min(v)));
        if let G::Touch { t0, long: false, moved: false, item, .. } = &self.g {
            let _ = item;
            m(t0 + LONG_PRESS_MS);
        }
        if let Some(s) = self.zoom_settle_at {
            m(s);
        }
        if self.indicator_until > self.last_tick {
            m(self.indicator_until);
        }
        t
    }

    // ---------- внутренности ----------

    pub(super) fn geo(&self) -> Geo {
        layout::geo(self.mode, self.rect[2], self.zoom, self.items.len())
    }
    pub(super) fn view_h(&self) -> f32 {
        self.rect[3]
    }
    fn clamp_scroll(&mut self) {
        let g = self.geo();
        self.scroll = self.scroll.clamp(0.0, layout::max_scroll(g.content_h, self.view_h()));
    }

    fn request_scan(&mut self, dir: &Path) {
        self.listings.entry(dir.to_path_buf()).or_insert(Listing::Loading);
        let _ = self.scan_tx.send((dir.to_path_buf(), self.show_hidden));
    }

    fn sync_watch(&mut self) {
        let mut keep: HashSet<PathBuf> = HashSet::new();
        keep.insert(self.root.clone());
        for d in &self.expanded {
            keep.insert(d.clone());
        }
        if let Some(w) = &mut self.watcher {
            w.retain_only(&keep);
        }
    }

    fn rebuild(&mut self) {
        fn walk(v: &FilesView, dir: &Path, depth: u16, out: &mut Vec<Item>) {
            let Some(Listing::Ready(es)) = v.listings.get(dir) else { return };
            for e in es {
                let open = e.kind == Kind::Dir && v.expanded.contains(&e.path);
                out.push(Item { e: e.clone(), depth, open });
                if open && depth < 16 && v.mode == Mode::Tree {
                    walk(v, &e.path, depth + 1, out);
                }
            }
        }
        let mut items = vec![];
        let root = self.root.clone();
        walk(self, &root, 0, &mut items);
        self.items = items;
        let have: BTreeSet<PathBuf> = self.items.iter().map(|i| i.e.path.clone()).collect();
        let pruned: BTreeSet<PathBuf> = self.sel.iter().filter(|p| have.contains(*p)).cloned().collect();
        if pruned != self.sel {
            self.set_sel(pruned);
        }
        self.clamp_scroll();
        self.dirty = true;
    }

    fn set_sel(&mut self, s: BTreeSet<PathBuf>) {
        if s != self.sel {
            self.sel = s;
            self.out.push(Out::Selection(self.sel.iter().cloned().collect()));
            self.dirty = true;
        }
    }

    fn index_of(&self, p: &Path) -> Option<usize> {
        self.items.iter().position(|i| i.e.path == p)
    }

    /// Фоновая работа: результаты чтения папок, inotify, миниатюры, анимации и таймеры.
    pub fn tick(&mut self, now: u64) {
        let dt = if self.last_tick == 0 { 16.0 } else { (now.saturating_sub(self.last_tick) as f32).clamp(1.0, 100.0) } / 1000.0;
        self.last_tick = now;
        // результаты чтения папок
        let res: Vec<_> = std::mem::take(&mut *self.scan_out.lock().unwrap());
        let mut changed = false;
        for (dir, r) in res {
            if dir != self.root && !self.expanded.contains(&dir) {
                continue;
            }
            self.listings.insert(dir, match r {
                Ok(v) => Listing::Ready(v),
                Err(e) => Listing::Failed(e),
            });
            changed = true;
        }
        // изменения на диске
        let dirs = self.watcher.as_ref().map(|w| w.take_changed()).unwrap_or_default();
        for d in dirs {
            if d == self.root || self.expanded.contains(&d) {
                self.request_scan(&d);
            } else if let Some(par) = d.parent() {
                // исчезла/переехала раскрытая папка
                if self.expanded.contains(&d) || par == self.root {
                    self.request_scan(par);
                }
            }
        }
        if changed {
            // свернуть раскрытые папки, которых больше нет
            let gone: Vec<PathBuf> = self.expanded.iter().filter(|p| matches!(self.listings.get(*p), Some(Listing::Failed(ListErr::NotFound)))).cloned().collect();
            for p in gone {
                self.expanded.remove(&p);
                self.listings.remove(&p);
            }
            self.rebuild();
            self.sync_watch();
        }
        if self.thumbs.pump() {
            self.dirty = true;
        }
        // долгое нажатие
        if let G::Touch { id, t0, item, long, moved, x0, y0, .. } = &mut self.g {
            if !*long && !*moved && now >= *t0 + LONG_PRESS_MS {
                *long = true;
                let (it, x, y, _id) = (*item, *x0, *y0, *id);
                self.pressed = None;
                self.context_at(it, x, y, ContextSource::Touch);
            }
        }
        // доводка масштаба до порога
        if let Some(s) = self.zoom_settle_at {
            if now >= s {
                self.zoom_settle_at = None;
                if !matches!(self.g, G::Pinch { .. }) {
                    self.zoom_target = Some(layout::snap_zoom(self.zoom));
                }
            }
        }
        if let Some(t) = self.zoom_target {
            let k = 1.0 - (-dt / 0.07).exp();
            let (fx, fy) = (self.rect[2] / 2.0, self.rect[3] / 2.0);
            let nz = if (t - self.zoom).abs() < 0.3 { t } else { self.zoom + (t - self.zoom) * k };
            self.apply_zoom(nz, fx, fy);
            if nz == t {
                self.zoom_target = None;
            }
            self.dirty = true;
        }
        // инерция прокрутки
        if self.vel != 0.0 {
            let max = layout::max_scroll(self.geo().content_h, self.view_h());
            self.scroll += self.vel * dt;
            if self.scroll <= 0.0 || self.scroll >= max {
                self.scroll = self.scroll.clamp(0.0, max);
                self.vel = 0.0;
            }
            self.vel *= (-dt * 3.5).exp();
            if self.vel.abs() < 8.0 {
                self.vel = 0.0;
            }
            self.dirty = true;
        }
        if self.indicator_until != 0 && now >= self.indicator_until {
            self.indicator_until = 0;
            self.dirty = true;
        }
    }

    fn apply_zoom(&mut self, nz: f32, fx: f32, fy: f32) {
        let h0 = self.geo().content_h.max(1.0);
        self.zoom = layout::clamp_zoom(nz);
        let h1 = self.geo().content_h;
        self.scroll = (self.scroll + fy) * h1.max(1.0) / h0 - fy;
        self.clamp_scroll();
        let _ = fx;
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.rect[0] && y >= self.rect[1] && x < self.rect[0] + self.rect[2] && y < self.rect[1] + self.rect[3]
    }

    fn item_at(&self, lx: f32, ly: f32) -> Option<usize> {
        self.geo().hit(lx, ly + self.scroll)
    }

    pub(super) fn chevron_rect(&self, i: usize) -> Option<[f32; 2]> {
        if self.mode != Mode::Tree {
            return None;
        }
        let it = &self.items[i];
        if it.e.kind != Kind::Dir || it.e.count == Some(0) {
            return None;
        }
        let x = 8.0 + it.depth as f32 * INDENT;
        Some([x - 6.0, x + 34.0])
    }

    fn toggle_expand(&mut self, i: usize) {
        let p = self.items[i].e.path.clone();
        if self.expanded.contains(&p) {
            // свернуть, сняв выбор со вложенного
            self.expanded.retain(|q| !q.starts_with(&p) || q == &p);
            self.expanded.remove(&p);
        } else {
            self.expanded.insert(p.clone());
            self.request_scan(&p); // свежий список при раскрытии
        }
        self.rebuild();
        self.sync_watch();
    }

    pub fn open_path_now(&mut self, p: &Path) {
        self.out.push(Out::Open(p.to_path_buf()));
        if self.auto_open {
            open_external(p);
        }
    }

    fn context_at(&mut self, item: Option<usize>, lx: f32, ly: f32, src: ContextSource) {
        let (x, y) = (self.rect[0] + lx, self.rect[1] + ly);
        let (target, items) = match item {
            Some(i) => {
                let p = self.items[i].e.path.clone();
                if !self.sel.contains(&p) {
                    self.set_sel(std::iter::once(p.clone()).collect());
                    self.anchor = Some(p.clone());
                }
                self.focus = Some(p);
                (ContextTarget::Items, self.selected_paths())
            }
            None => (ContextTarget::Empty, vec![]),
        };
        self.out.push(Out::Context(ContextRequest { x, y, target, items, dir: self.root.clone(), source: src }));
        self.dirty = true;
    }

    /// Щелчок/касание по элементу с учётом модификаторов.
    fn click_item(&mut self, i: usize, mods: Mods, toggle_mode: bool) {
        let p = self.items[i].e.path.clone();
        if mods.shift && self.anchor.is_some() {
            let a = self.anchor.as_ref().and_then(|a| self.index_of(a)).unwrap_or(i);
            let (lo, hi) = (a.min(i), a.max(i));
            let mut s: BTreeSet<PathBuf> = if mods.ctrl { self.sel.clone() } else { BTreeSet::new() };
            for k in lo..=hi {
                s.insert(self.items[k].e.path.clone());
            }
            self.set_sel(s);
        } else if mods.ctrl || toggle_mode {
            let mut s = self.sel.clone();
            if !s.remove(&p) {
                s.insert(p.clone());
            }
            self.set_sel(s);
            self.anchor = Some(p.clone());
        } else {
            self.set_sel(std::iter::once(p.clone()).collect());
            self.anchor = Some(p.clone());
        }
        self.focus = Some(p);
        self.dirty = true;
    }

    // ---------- касание ----------

    pub fn touch_down(&mut self, id: i32, x: f32, y: f32, now: u64) {
        if !self.contains(x, y) && !matches!(self.g, G::Touch { .. }) {
            return;
        }
        let (lx, ly) = (x - self.rect[0], y - self.rect[1]);
        self.touches.push((id, x, y));
        self.vel = 0.0;
        match &self.g {
            G::Idle => {
                let item = self.item_at(lx, ly);
                self.pressed = item;
                self.g = G::Touch { id, x0: lx, y0: ly, t0: now, item, long: false, moved: false, last_y: ly, last_t: now };
                self.dirty = true;
            }
            G::Touch { id: first, .. } if *first != id => {
                // второй палец — щипок
                if let Some(&(_, ax, ay)) = self.touches.iter().find(|t| t.0 == *first) {
                    let d0 = ((ax - x).powi(2) + (ay - y).powi(2)).sqrt().max(1.0);
                    self.pressed = None;
                    self.g = G::Pinch { a: *first, b: id, d0, z0: self.zoom };
                    self.zoom_target = None;
                    self.zoom_settle_at = None;
                }
            }
            _ => {}
        }
    }

    pub fn touch_move(&mut self, id: i32, x: f32, y: f32, now: u64) {
        if let Some(t) = self.touches.iter_mut().find(|t| t.0 == id) {
            t.1 = x;
            t.2 = y;
        }
        let (lx, ly) = (x - self.rect[0], y - self.rect[1]);
        match &mut self.g {
            G::Touch { id: tid, x0, y0, moved, long, last_y, last_t, .. } if *tid == id => {
                if *long {
                    return;
                }
                if !*moved && ((lx - *x0).powi(2) + (ly - *y0).powi(2)).sqrt() > TOUCH_SLOP {
                    *moved = true;
                    self.pressed = None;
                    self.dirty = true;
                }
                if *moved {
                    let dy = *last_y - ly;
                    let dtm = now.saturating_sub(*last_t).max(1) as f32 / 1000.0;
                    let v = dy / dtm;
                    self.vel = if self.vel == 0.0 { v } else { 0.6 * v + 0.4 * self.vel };
                    *last_y = ly;
                    *last_t = now;
                    let max = layout::max_scroll(self.geo_h(), self.rect[3]);
                    self.scroll = (self.scroll + dy).clamp(0.0, max);
                    self.dirty = true;
                }
            }
            G::Pinch { a, b, d0, z0 } => {
                let (a, b, d0, z0) = (*a, *b, *d0, *z0);
                let pa = self.touches.iter().find(|t| t.0 == a).copied();
                let pb = self.touches.iter().find(|t| t.0 == b).copied();
                if let (Some(pa), Some(pb)) = (pa, pb) {
                    let d = ((pa.1 - pb.1).powi(2) + (pa.2 - pb.2).powi(2)).sqrt().max(1.0);
                    let fy = (pa.2 + pb.2) / 2.0 - self.rect[1];
                    self.apply_zoom(z0 * d / d0, 0.0, fy);
                    self.indicator_until = now + INDICATOR_MS;
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    fn geo_h(&self) -> f32 {
        self.geo().content_h
    }

    pub fn touch_up(&mut self, id: i32, now: u64) {
        self.touches.retain(|t| t.0 != id);
        match std::mem::replace(&mut self.g, G::Idle) {
            G::Touch { id: tid, x0, y0, item, long, moved, .. } if tid == id => {
                self.pressed = None;
                self.dirty = true;
                if long {
                    return;
                }
                if moved {
                    // инерция уже в self.vel; слишком слабую гасим
                    if self.vel.abs() < 40.0 {
                        self.vel = 0.0;
                    }
                    return;
                }
                self.vel = 0.0;
                self.tap(item, x0, y0, now);
            }
            G::Pinch { a, b, .. } => {
                let other = if a == id { b } else { a };
                // оставшийся палец не должен превращаться в тап/прокрутку
                self.touches.retain(|t| t.0 != other);
                self.g = G::Idle;
                self.zoom_target = Some(layout::snap_zoom(self.zoom));
                self.indicator_until = now + INDICATOR_MS;
                self.dirty = true;
            }
            other => self.g = other,
        }
    }

    pub fn touch_cancel(&mut self, id: i32) {
        self.touches.retain(|t| t.0 != id);
        if !matches!(self.g, G::Idle) {
            self.g = G::Idle;
            self.pressed = None;
            self.vel = 0.0;
            if self.touches.is_empty() && !matches!(self.g, G::Pinch { .. }) {
                self.zoom_target = Some(layout::snap_zoom(self.zoom));
            }
            self.dirty = true;
        }
    }

    fn tap(&mut self, item: Option<usize>, lx: f32, ly: f32, now: u64) {
        let _ = ly;
        let Some(i) = item else {
            self.clear_selection();
            self.last_tap = None;
            return;
        };
        if let Some(r) = self.chevron_rect(i) {
            if lx >= r[0] && lx <= r[1] {
                self.toggle_expand(i);
                self.last_tap = None;
                return;
            }
        }
        let p = self.items[i].e.path.clone();
        if let Some((lp, t)) = &self.last_tap {
            if *lp == p && now.saturating_sub(*t) <= DOUBLE_MS {
                self.last_tap = None;
                self.set_sel(std::iter::once(p.clone()).collect());
                self.open_path_now(&p);
                return;
            }
        }
        self.last_tap = Some((p, now));
        self.click_item(i, Mods::default(), false);
    }

    // ---------- мышь ----------

    pub fn mouse_down(&mut self, btn: u8, x: f32, y: f32, mods: Mods, now: u64) {
        if !self.contains(x, y) {
            return;
        }
        let (lx, ly) = (x - self.rect[0], y - self.rect[1]);
        let item = self.item_at(lx, ly);
        self.vel = 0.0;
        if btn == 3 {
            // ПКМ = долгое нажатие
            self.context_at(item, lx, ly, ContextSource::Mouse);
            return;
        }
        if btn != 1 {
            return;
        }
        if let Some(i) = item {
            if let Some(r) = self.chevron_rect(i) {
                if lx >= r[0] && lx <= r[1] {
                    self.toggle_expand(i);
                    return;
                }
            }
            let p = self.items[i].e.path.clone();
            // двойной щелчок
            if let Some((lp, t)) = &self.last_tap {
                if *lp == p && now.saturating_sub(*t) <= DOUBLE_MS && !mods.ctrl && !mods.shift {
                    self.last_tap = None;
                    self.set_sel(std::iter::once(p.clone()).collect());
                    self.open_path_now(&p);
                    return;
                }
            }
            self.last_tap = Some((p.clone(), now));
            // не сбрасываем многоэлементный выбор до отпускания, если нажали на выбранный (будущее перетаскивание)
            if !(self.sel.contains(&p) && !mods.ctrl && !mods.shift) {
                self.click_item(i, mods, false);
            }
            self.pressed = Some(i);
            self.g = G::Mouse { x0: lx, y0: ly, item, moved: false, mods };
        } else {
            self.last_tap = None;
            let base = if mods.ctrl || mods.shift { self.sel.clone() } else { BTreeSet::new() };
            if base.is_empty() {
                self.clear_selection();
            }
            self.g = G::Band { cx0: lx, cy0: ly + self.scroll, x1: lx, y1: ly, base };
        }
        self.dirty = true;
    }

    pub fn mouse_move(&mut self, x: f32, y: f32, _now: u64) {
        let (lx, ly) = (x - self.rect[0], y - self.rect[1]);
        let inside = self.contains(x, y);
        match &mut self.g {
            G::Band { cx0, cy0, x1, y1, base } => {
                *x1 = lx;
                *y1 = ly;
                let (bx0, by0, bx1, by1) = (*cx0, *cy0, lx, ly + self.scroll);
                let base = base.clone();
                let g = self.geo();
                let hits = g.in_rect(bx0, by0, bx1, by1);
                let mut s = base;
                for k in hits {
                    s.insert(self.items[k].e.path.clone());
                }
                self.band = Some([bx0, by0 - self.scroll, bx1 - bx0, by1 - self.scroll - (by0 - self.scroll)]);
                self.set_sel(s);
                self.dirty = true;
            }
            G::Mouse { x0, y0, moved, .. } => {
                if ((lx - *x0).powi(2) + (ly - *y0).powi(2)).sqrt() > TOUCH_SLOP {
                    *moved = true;
                }
            }
            _ => {
                let h = if inside { self.item_at(lx, ly) } else { None };
                if h != self.hover {
                    self.hover = h;
                    self.dirty = true;
                }
            }
        }
    }

    pub fn mouse_up(&mut self, btn: u8, _x: f32, _y: f32, _now: u64) {
        if btn != 1 {
            return;
        }
        match std::mem::replace(&mut self.g, G::Idle) {
            G::Mouse { item: Some(i), moved: false, mods, .. } => {
                // отпустили на выбранном без перетаскивания — оставить только его
                if i < self.items.len() && !mods.ctrl && !mods.shift {
                    let p = self.items[i].e.path.clone();
                    if self.sel.len() > 1 && self.sel.contains(&p) {
                        self.set_sel(std::iter::once(p).collect());
                    }
                }
            }
            G::Band { .. } => {}
            _ => {}
        }
        self.pressed = None;
        self.band = None;
        self.dirty = true;
    }

    pub fn mouse_leave(&mut self) {
        if self.hover.take().is_some() {
            self.dirty = true;
        }
    }

    /// Колесо: dy>0 — вниз (в «щелчках»). Ctrl+колесо — масштаб вокруг курсора.
    pub fn wheel(&mut self, _dx: f32, dy: f32, x: f32, y: f32, mods: Mods, now: u64) {
        if !self.contains(x, y) {
            return;
        }
        if mods.ctrl {
            let fy = y - self.rect[1];
            self.zoom_target = None;
            self.apply_zoom(self.zoom * 1.1f32.powf(-dy), 0.0, fy);
            self.zoom_settle_at = Some(now + ZOOM_SETTLE_MS);
            self.indicator_until = now + INDICATOR_MS;
        } else {
            let max = layout::max_scroll(self.geo_h(), self.rect[3]);
            self.scroll = (self.scroll + dy * 56.0).clamp(0.0, max);
            self.vel = 0.0;
        }
        self.dirty = true;
    }

    // ---------- клавиатура ----------

    /// true — клавиша обработана виджетом.
    pub fn key(&mut self, k: Key, mods: Mods) -> bool {
        use Key::*;
        let sel = self.selected_paths();
        match (k, mods.ctrl) {
            (A, true) => {
                self.select_all();
                return true;
            }
            (C, true) => self.out.push(Out::Shortcut(Shortcut::Copy, sel)),
            (X, true) => self.out.push(Out::Shortcut(Shortcut::Cut, sel)),
            (V, true) => self.out.push(Out::Shortcut(Shortcut::Paste, sel)),
            (Z, true) => self.out.push(Out::Shortcut(Shortcut::Undo, sel)),
            (N, true) if mods.shift => self.out.push(Out::Shortcut(Shortcut::NewFolder, sel)),
            (Delete, _) => self.out.push(Out::Shortcut(Shortcut::Delete, sel)),
            (F2, _) => self.out.push(Out::Shortcut(Shortcut::Rename, sel)),
            (Enter, _) if mods.alt => self.out.push(Out::Shortcut(Shortcut::Properties, sel)),
            (Plus, true) => self.zoom_to(layout::step_zoom(self.zoom, true)),
            (Minus, true) => self.zoom_to(layout::step_zoom(self.zoom, false)),
            (Zero, true) => self.zoom_to(layout::ZOOM_DEFAULT),
            (Esc, _) => {
                if sel.is_empty() {
                    return false;
                }
                self.clear_selection();
            }
            (Enter, _) => {
                let Some(f) = self.focus.clone().or_else(|| sel.first().cloned()) else { return false };
                self.open_path_now(&f);
            }
            (Space, true) => {
                if let Some(i) = self.focus.as_ref().and_then(|f| self.index_of(f)) {
                    self.click_item(i, Mods { ctrl: true, ..Mods::default() }, false);
                }
            }
            (Up | Down | Left | Right | Home | End | PageUp | PageDown, _) => return self.navigate(k, mods),
            _ => return false,
        }
        true
    }

    fn zoom_to(&mut self, z: f32) {
        self.zoom_target = Some(layout::clamp_zoom(z));
        self.indicator_until = self.last_tick + INDICATOR_MS;
        self.dirty = true;
    }

    fn navigate(&mut self, k: Key, mods: Mods) -> bool {
        use Key::*;
        let n = self.items.len();
        if n == 0 {
            return false;
        }
        let g = self.geo();
        let cur = self.focus.as_ref().and_then(|f| self.index_of(f));
        // Tree: Right/Left раскрывают/сворачивают
        if self.mode == Mode::Tree {
            if let Some(c) = cur {
                if k == Right && self.chevron_rect(c).is_some() && !self.items[c].open {
                    self.toggle_expand(c);
                    return true;
                }
                if k == Left {
                    if self.items[c].open {
                        self.toggle_expand(c);
                        return true;
                    }
                    let d = self.items[c].depth;
                    if d > 0 {
                        if let Some(par) = (0..c).rev().find(|&j| self.items[j].depth < d) {
                            return self.move_focus(par, mods);
                        }
                    }
                    return true;
                }
            }
        }
        let page = ((self.rect[3] / g.cell_h).floor() as usize).max(1) * g.cols;
        let target = match (cur, k) {
            (None, _) => 0,
            (Some(c), Right) if self.mode != Mode::Tree => (c + 1).min(n - 1),
            (Some(c), Left) if self.mode != Mode::Tree => c.saturating_sub(1),
            (Some(c), Down) => (c + g.cols).min(n - 1),
            (Some(c), Up) => c.saturating_sub(g.cols),
            (Some(c), PageDown) => (c + page).min(n - 1),
            (Some(c), PageUp) => c.saturating_sub(page),
            (Some(_), Home) => 0,
            (Some(_), End) => n - 1,
            (Some(c), _) => c,
        };
        self.move_focus(target, mods)
    }

    fn move_focus(&mut self, t: usize, mods: Mods) -> bool {
        let p = self.items[t].e.path.clone();
        if mods.shift {
            let a = self.anchor.as_ref().and_then(|a| self.index_of(a)).unwrap_or(t);
            let (lo, hi) = (a.min(t), a.max(t));
            let s: BTreeSet<PathBuf> = (lo..=hi).map(|k| self.items[k].e.path.clone()).collect();
            self.set_sel(s);
        } else if mods.ctrl {
            // только фокус
        } else {
            self.set_sel(std::iter::once(p.clone()).collect());
            self.anchor = Some(p.clone());
        }
        self.focus = Some(p);
        let g = self.geo();
        self.scroll = g.reveal(t, self.scroll, self.rect[3]).clamp(0.0, layout::max_scroll(g.content_h, self.rect[3]));
        self.dirty = true;
        true
    }

    // ---------- для рисования / тестов ----------

    pub fn is_focus(&self, i: usize) -> bool {
        self.focus.as_ref().map_or(false, |f| *f == self.items[i].e.path)
    }
    pub fn root_state(&self) -> RootState {
        match self.listings.get(&self.root) {
            None | Some(Listing::Loading) => RootState::Loading,
            Some(Listing::Failed(e)) => RootState::Error(*e),
            Some(Listing::Ready(v)) if v.is_empty() => RootState::Empty,
            Some(Listing::Ready(_)) => RootState::Items,
        }
    }
    pub fn scroll_pos(&self) -> f32 {
        self.scroll
    }
    pub fn set_scroll(&mut self, s: f32) {
        self.scroll = s;
        self.clamp_scroll();
        self.dirty = true;
    }
    pub fn expand_all_top(&mut self) {
        let dirs: Vec<PathBuf> = self.items.iter().filter(|i| i.e.kind == Kind::Dir).map(|i| i.e.path.clone()).collect();
        for d in dirs {
            self.expanded.insert(d.clone());
            self.request_scan(&d);
        }
        self.sync_watch();
    }
    pub fn expand(&mut self, p: &Path) {
        self.expanded.insert(p.to_path_buf());
        self.request_scan(p);
        self.sync_watch();
    }
    /// Центр ячейки i в координатах поверхности (для тестов и подсказок).
    pub fn item_center(&self, i: usize) -> (f32, f32) {
        let r = self.geo().rect(i);
        let (cx, cy) = match self.mode {
            Mode::Tree => (self.rect[2] / 2.0 + 20.0, r[1] + r[3] / 2.0),
            _ => (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0),
        };
        (self.rect[0] + cx, self.rect[1] + cy - self.scroll)
    }
    pub fn item_name(&self, i: usize) -> &str {
        &self.items[i].e.file
    }
    pub fn item_kind(&self, i: usize) -> Kind {
        self.items[i].e.kind
    }
    pub fn item_has_chevron(&self, i: usize) -> bool {
        self.chevron_rect(i).is_some()
    }
    pub fn set_band_for_test(&mut self, r: Option<[f32; 4]>) {
        self.band = r;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootState {
    Loading,
    Error(ListErr),
    Empty,
    Items,
}

/// Запуск файла/папки/ярлыка приложения во внешней программе. Не блокирует; процесс собирается отдельным потоком.
pub fn open_external(p: &Path) {
    use std::process::{Command, Stdio};
    let is_app = p.extension().map_or(false, |e| e == "desktop");
    let try_cmd = |prog: &str, args: &[&str]| -> bool {
        match Command::new(prog).args(args).arg(p).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(mut ch) => {
                let _ = std::thread::Builder::new().name("n9-files-open".into()).spawn(move || {
                    let _ = ch.wait();
                });
                true
            }
            Err(_) => false,
        }
    };
    if is_app {
        if try_cmd("gio", &["launch"]) {
            return;
        }
    } else if try_cmd("gio", &["open"]) {
        return;
    }
    try_cmd("xdg-open", &[]);
}
