// Склейка стола: режим android|grid|live, каталог, ввод, меню, запуск.
// Android не трогает касания дома. qmenu шторки здесь нет.

use super::ctxmenu::{self, Hit, Menu};
use super::desk_fs::{self, Cmd, Desk, Watch};
use super::desk_grid::{self, Cell};
use super::desk_input::{Evt, In, Ptr};
use super::desk_live::{self, Model, STATUS_H};
use super::desk_types::{LiveView, Mode, Node, SortKey};
use super::mime_open;
use super::shell_extra::{self, KeyAct};
use crate::apps::App;
use crate::draw::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LONG_MS: u64 = 450;
const LINK_BODY: &str = "[Desktop Entry]\nType=Application\nName=Ссылка\nExec=true\n";

#[derive(Clone, Debug)]
struct DeskApp {
    id: String,
    name: String,
    icon: String,
    exec: String,
    index: usize,
}

struct Rename {
    path: String,
    buf: String,
    preedit: String,
}

#[derive(Clone, Copy)]
enum Grab {
    Content,
    Menu,
    MenuDismiss,
    CommitRename,
    CancelRename,
    Props,
    Hold,
    ExitSel,
    CopySel,
    MoreSel,
    View(LiveView),
    Page(usize),
}

pub enum Effect {
    Launch(usize),
    Spawn(Vec<String>),
    Settings,
    Home,
    Recents,
}

pub struct Host {
    mode: Mode,
    desk: Desk,
    watch: Option<Watch>,
    live: Model,
    input: In,
    apps: Vec<DeskApp>,
    page: usize,
    page_dx: f32,
    selected: Vec<String>,
    order: Vec<String>,
    order_path: PathBuf,
    hidden_path: PathBuf,
    live_path: PathBuf,
    live_saved: String,
    hidden: HashSet<String>,
    trash: PathBuf,
    menu: Option<Menu>,
    menu_parent: Option<Menu>,
    target: String,
    rename: Option<Rename>,
    props: Option<String>,
    toast: String,
    toast_until: Option<Instant>,
    show_apps: bool,
    screen: (f32, f32),
    born: Instant,
    finger: Option<i32>,
    second: Option<i32>,
    grab: Option<Grab>,
    x0: f32,
    y0: f32,
    px: f32,
    py: f32,
    down_key: String,
    long_at: Option<Instant>,
    scroll_origin: f32,
    scroll_set: bool,
    max_scroll: f32,
    drop_slot: Option<usize>,
    drag: Option<(String, f32, f32)>,
    grid_hits: Vec<desk_grid::HitBox>,
    live_hits: Vec<desk_live::Hit>,
    pngs: HashMap<String, tiny_skia::Pixmap>,
    png_miss: HashSet<String>,
    effects: Vec<Effect>,
}

impl Host {
    pub fn open(mode_pref: &str, apps: &[App]) -> Self {
        let mode = match std::env::var("N9_DESKTOP_MODE") {
            Ok(s) => Mode::parse(&s),
            Err(_) => Mode::parse(mode_pref),
        };
        let root = root_for(mode);
        let trash = trash_for();
        let dir = crate::sys::config_dir();
        let show = std::env::var("N9_DESK_APPS").ok().as_deref() != Some("0");
        Self::at(mode, &root, &trash, &dir.join("desktop-order.txt"), &dir.join("desktop-hidden.txt"), apps, show)
    }

    /// Режим из Настроек отличается от открытого (N9_DESKTOP_MODE закрепляет режим).
    pub fn wants_mode(&self, mode_pref: &str) -> bool {
        std::env::var("N9_DESKTOP_MODE").is_err() && Mode::parse(mode_pref) != self.mode
    }

    /// Каталог приложений сменился: перестроить список и порядок ячеек (ключи `app:<id>` не меняются).
    pub fn set_apps(&mut self, apps: &[App]) {
        self.apps = apps.iter().enumerate().map(|(index, a)| DeskApp { id: a.id.clone(), name: a.name.clone(), icon: a.icon.clone(), exec: a.exec.clone(), index }).collect();
        if self.mode != Mode::Android {
            self.sync_order();
            self.save_order();
        }
    }

    fn at(mode: Mode, root: &Path, trash: &Path, order_path: &Path, hidden_path: &Path, apps: &[App], show_apps: bool) -> Self {
        let desk = if mode == Mode::Android {
            desk_fs::open_dir(Path::new("/n9-missing-desktop"))
        } else {
            desk_fs::open_dir(root)
        };
        let watch = if mode == Mode::Android { None } else { desk_fs::arm_watch(root) };
        let mut h = Self {
            mode,
            desk,
            watch,
            live: Model::new(),
            input: In::new(48.0),
            apps: apps
                .iter()
                .enumerate()
                .map(|(index, a)| DeskApp { id: a.id.clone(), name: a.name.clone(), icon: a.icon.clone(), exec: a.exec.clone(), index })
                .collect(),
            page: 0,
            page_dx: 0.0,
            selected: Vec::new(),
            order: Vec::new(),
            order_path: order_path.to_path_buf(),
            hidden_path: hidden_path.to_path_buf(),
            live_path: order_path.with_file_name("desktop-live.txt"),
            live_saved: String::new(),
            hidden: HashSet::new(),
            trash: trash.to_path_buf(),
            menu: None,
            menu_parent: None,
            target: String::new(),
            rename: None,
            props: None,
            toast: String::new(),
            toast_until: None,
            show_apps,
            screen: (393.0, 851.0),
            born: Instant::now(),
            finger: None,
            second: None,
            grab: None,
            x0: 0.0,
            y0: 0.0,
            px: 0.0,
            py: 0.0,
            down_key: String::new(),
            long_at: None,
            scroll_origin: 0.0,
            scroll_set: false,
            max_scroll: 0.0,
            drop_slot: None,
            drag: None,
            grid_hits: Vec::new(),
            live_hits: Vec::new(),
            pngs: HashMap::new(),
            png_miss: HashSet::new(),
            effects: Vec::new(),
        };
        if mode != Mode::Android {
            h.order = desk_fs::load_order(&h.order_path);
            h.hidden = desk_fs::load_order(&h.hidden_path).into_iter().collect();
            if mode == Mode::Live {
                if let Ok(txt) = std::fs::read_to_string(&h.live_path) {
                    desk_live::state_from_text(&mut h.live, &txt);
                }
                h.live_saved = desk_live::state_to_text(&h.live);
                h.input.set_icon(h.live.icon_px);
            }
            if h.order.is_empty() {
                let (sk, asc) = (h.live.sort, h.live.asc);
                desk_fs::sort_nodes(&mut h.desk.nodes, sk, asc);
            }
            h.sync_order();
            h.live.root_label = h.desk.root.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Дом".into());
        }
        h
    }

    pub fn engaged(&self) -> bool {
        self.mode != Mode::Android
    }

    pub fn tracking(&self) -> bool {
        self.finger.is_some()
    }

    pub fn owns(&self, id: i32) -> bool {
        self.finger == Some(id) || self.second == Some(id)
    }

    pub fn renaming(&self) -> bool {
        self.rename.is_some()
    }

    pub fn rename_buf(&self) -> Option<String> {
        self.rename.as_ref().map(|r| r.buf.clone())
    }

    pub fn watch_fd(&self) -> Option<i32> {
        self.watch.as_ref().map(|w| w.fd).filter(|fd| *fd >= 0)
    }

    pub fn deadline(&self) -> Option<Instant> {
        match (self.long_at, self.toast_until) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    pub fn poll_watch(&mut self) -> bool {
        if !self.engaged() {
            return false;
        }
        let changed = self.watch.as_mut().is_some_and(|w| w.changed());
        if !changed {
            return false;
        }
        desk_fs::reload(&mut self.desk);
        self.pngs.clear();
        self.png_miss.clear();
        self.sync_order();
        true
    }

    /// Кадр дампа: меню, вид, выделение. Каталог уже прочитан из `N9_DESK_DIR`.
    pub fn pose(&mut self, view: &str) {
        if !self.engaged() {
            return;
        }
        match view {
            "desk-empty" => {
                self.show_apps = false;
                self.sync_order();
            }
            "ctx-empty" => {
                self.show_apps = false;
                self.sync_order();
                self.menu = Some(ctxmenu::menu_empty(false));
            }
            "desk-live" => {
                self.live.set_view(LiveView::Icons);
                self.sync_icon();
            }
            // Кадры щипка: тот же каталог, масштаб как после раздвигания/сведения пальцев.
            "desk-live-big" | "desk-live-small" => {
                self.live.set_view(LiveView::Icons);
                let px = if view == "desk-live-big" { 112.0 } else { 24.0 };
                self.live.rescale(px, self.screen.0);
                self.sync_icon();
            }
            "desk-compact" => {
                self.live.set_view(LiveView::Compact);
                self.sync_icon();
            }
            "desk-tree" => {
                self.live.set_view(LiveView::Tree);
                self.expand_first();
                self.sync_icon();
            }
            "ctx-folder" => self.pose_dir_menu(),
            "ctx-file" => self.pose_file_menu(),
            "ctx-app" => {
                self.menu = Some(ctxmenu::menu_app());
            }
            "ctx-select" => {
                self.selected = self.desk.nodes.iter().take(2).map(|n| n.key.clone()).collect();
                self.input.set_select(true);
            }
            _ => {}
        }
    }

    pub fn pointer_down(&mut self, id: i32, x: f32, y: f32, now: Instant, screen: (f32, f32)) {
        if !self.engaged() {
            return;
        }
        self.screen = screen;
        self.px = x;
        self.py = y;
        if self.finger.is_some() {
            if self.second.is_none() && matches!(self.grab, Some(Grab::Content)) {
                self.second = Some(id);
                let ev = self.input.pointer(Ptr::SecondDown, x, y, self.ms(now), "");
                self.apply(ev, now);
            }
            return;
        }
        self.finger = Some(id);
        self.x0 = x;
        self.y0 = y;
        self.page_dx = 0.0;
        self.scroll_set = false;
        let grab = self.classify(x, y);
        self.grab = Some(grab);
        if matches!(grab, Grab::Content) {
            let hit = self.hit_key(x, y);
            self.down_key = hit.clone();
            let ev = self.input.pointer(Ptr::Down, x, y, self.ms(now), &hit);
            self.apply(ev, now);
            self.long_at = Some(now + Duration::from_millis(LONG_MS));
        } else {
            self.down_key.clear();
            self.long_at = None;
        }
    }

    pub fn pointer_move(&mut self, id: i32, x: f32, y: f32, now: Instant) {
        if !self.engaged() {
            return;
        }
        if self.second == Some(id) {
            let ev = self.input.pointer(Ptr::SecondMove, x, y, self.ms(now), "");
            self.apply(ev, now);
            return;
        }
        if self.finger != Some(id) {
            return;
        }
        self.px = x;
        self.py = y;
        if self.mode == Mode::Grid && self.down_key.is_empty() && matches!(self.grab, Some(Grab::Content)) {
            self.page_dx = x - self.x0;
        }
        if matches!(self.grab, Some(Grab::Content)) {
            let hit = self.hit_key(x, y);
            let ev = self.input.pointer(Ptr::Move, x, y, self.ms(now), &hit);
            self.apply(ev, now);
        }
    }

    pub fn pointer_up(&mut self, id: i32, now: Instant) {
        self.pointer_up_inner(id, now);
        self.save_live();
    }

    fn pointer_up_inner(&mut self, id: i32, now: Instant) {
        if !self.engaged() {
            return;
        }
        if self.second == Some(id) {
            let ev = self.input.pointer(Ptr::SecondUp, self.px, self.py, self.ms(now), "");
            self.second = None;
            self.apply(ev, now);
            return;
        }
        if self.finger != Some(id) {
            return;
        }
        self.finger = None;
        self.long_at = None;
        let grab = self.grab.take();
        let moved = (self.px - self.x0).hypot(self.py - self.y0) > 8.0;
        match grab {
            Some(Grab::Content) => {
                let ev = self.input.pointer(Ptr::Up, self.px, self.py, self.ms(now), "");
                self.apply(ev, now);
                self.finish_page();
            }
            Some(Grab::Menu) if !moved => self.menu_tap(self.px, self.py),
            Some(Grab::MenuDismiss) | Some(Grab::Menu) => {
                self.menu = None;
                self.menu_parent = None;
            }
            Some(Grab::CommitRename) if !moved => self.commit_rename(),
            Some(Grab::CancelRename) if !moved => self.rename = None,
            Some(Grab::Props) => self.props = None,
            Some(Grab::ExitSel) if !moved => {
                self.input.set_select(false);
                self.selected.clear();
            }
            Some(Grab::CopySel) if !moved => self.run(Cmd::Copy(self.act_paths())),
            Some(Grab::MoreSel) if !moved => {
                self.menu = Some(ctxmenu::menu_multi(self.selected.len().max(1)));
            }
            Some(Grab::View(v)) if !moved => {
                self.live.set_view(v);
                self.sync_icon();
            }
            Some(Grab::Page(i)) if !moved => {
                self.page = i;
                self.page_dx = 0.0;
            }
            Some(Grab::Hold) | None => {}
            _ => {}
        }
    }

    pub fn pointer_cancel(&mut self) {
        self.finger = None;
        self.second = None;
        self.grab = None;
        self.long_at = None;
        self.page_dx = 0.0;
        self.drag = None;
        let ev = self.input.pointer(Ptr::Cancel, 0.0, 0.0, 0, "");
        self.apply(ev, Instant::now());
    }

    pub fn right(&mut self, x: f32, y: f32, screen: (f32, f32)) {
        if !self.engaged() {
            return;
        }
        self.screen = screen;
        self.px = x;
        self.py = y;
        let hit = self.hit_key(x, y);
        let ev = self.input.pointer(Ptr::RightDown, x, y, 0, &hit);
        self.apply(ev, Instant::now());
    }

    pub fn wheel(&mut self, ctrl: bool, dy: f32) -> bool {
        if !self.engaged() {
            return false;
        }
        if self.menu.is_some() && !ctrl {
            if let Some(menu) = self.menu.as_mut() {
                let max = menu_max_scroll(menu, self.screen.0, self.screen.1);
                menu.scroll = (menu.scroll + dy).clamp(0.0, max);
            }
            return true;
        }
        let ev = self.input.pointer(Ptr::Wheel { ctrl, dy }, self.px, self.py, 0, "");
        self.apply(ev, Instant::now());
        self.save_live();
        true
    }

    pub fn key(&mut self, ctrl: bool, alt: bool, shift: bool, super_key: bool, key: &str) -> bool {
        if !self.engaged() {
            return false;
        }
        let Some(act) = shell_extra::key_act(ctrl, alt, shift, super_key, key) else {
            return false;
        };
        match act {
            KeyAct::Copy => self.run(Cmd::Copy(self.act_paths())),
            KeyAct::Cut => self.run(Cmd::Cut(self.act_paths())),
            KeyAct::Paste => self.run(Cmd::Paste),
            KeyAct::Undo => self.run(Cmd::Undo),
            KeyAct::SelectAll => {
                self.selected = self.order.clone();
                self.input.set_select(true);
            }
            KeyAct::InvertSel => self.invert(),
            KeyAct::Rename => self.begin_rename(),
            KeyAct::Delete => self.run(Cmd::Trash(self.act_paths())),
            KeyAct::Duplicate => {
                if let Some(p) = self.act_paths().into_iter().next() {
                    self.run(Cmd::Duplicate(p));
                }
            }
            KeyAct::AltTab => self.effects.push(Effect::Recents),
            KeyAct::SuperHome => self.effects.push(Effect::Home),
        }
        true
    }

    pub fn on_text(&mut self, e: &super::TextEv) {
        let done = {
            let Some(r) = self.rename.as_mut() else { return };
            match e {
                super::TextEv::Commit(t) => {
                    r.preedit.clear();
                    if let Some((line, _)) = t.split_once('\n') {
                        r.buf.push_str(line);
                        true
                    } else {
                        r.buf.push_str(t);
                        false
                    }
                }
                super::TextEv::Delete(before, _) => {
                    let mut left = *before as usize;
                    while left > 0 {
                        match r.buf.pop() {
                            Some(c) => left = left.saturating_sub(c.len_utf8()),
                            None => break,
                        }
                    }
                    false
                }
                super::TextEv::Preedit(t) => {
                    r.preedit = t.clone();
                    false
                }
            }
        };
        if done {
            self.commit_rename();
        }
    }

    /// Закрыть меню, переименование или выделение. false — перекрытия нет.
    pub fn back(&mut self) -> bool {
        if self.rename.is_some() {
            self.rename = None;
            return true;
        }
        if self.props.is_some() {
            self.props = None;
            return true;
        }
        if self.menu.is_some() {
            if let Some(parent) = self.menu_parent.take() {
                self.menu = Some(parent);
            } else {
                self.menu = None;
            }
            return true;
        }
        if self.input.select_on() {
            self.input.set_select(false);
            self.selected.clear();
            return true;
        }
        false
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        if let Some(t) = self.toast_until {
            if now >= t && !self.toast.is_empty() {
                self.toast.clear();
                self.toast_until = None;
                dirty = true;
            }
        }
        if self.finger.is_some() {
            let ev = self.input.tick(self.ms(now));
            if !ev.is_empty() {
                self.long_at = None;
                self.apply(ev, now);
                dirty = true;
            }
        }
        dirty
    }

    pub fn paint(&mut self, cv: &mut Cv, r: &mut super::Res, screen: (f32, f32), time: &str, date: &str) {
        if !self.engaged() {
            return;
        }
        self.screen = screen;
        match self.mode {
            Mode::Grid => self.paint_grid(cv, r, time, date),
            Mode::Live => self.paint_live(cv, r),
            Mode::Android => {}
        }
        if self.input.select_on() {
            ctxmenu::draw_sel_bar(cv, &mut r.fonts, self.selected.len());
            ctxmenu::draw_action_bar(cv, &mut r.fonts);
        }
        if let Some(menu) = self.menu.clone() {
            let panel = panel_for(&menu, screen.0, screen.1);
            ctxmenu::draw(cv, &mut r.fonts, &menu, &panel, false);
        }
        self.paint_rename(cv, r);
        self.paint_props(cv, r);
        self.paint_toast(cv, r);
    }

    fn paint_grid(&mut self, cv: &mut Cv, r: &mut super::Res, time: &str, date: &str) {
        let g = super::home_layout::grid_geom(cv.w(), cv.h());
        cv.txt_wall(&mut r.fonts.med, g.w / 2.0, g.clock_cy, 48.0, time, 1.0, 1.0);
        cv.txt_wall(&mut r.fonts.reg, g.w / 2.0, g.date_cy, 16.0, date, 0.9, 1.0);
        let cells = self.cells();
        let page = self.page;
        let dx = self.page_dx;
        let selected = self.selected.clone();
        let slot = self.drop_slot;
        let hits = desk_grid::draw(cv, &mut r.fonts, &mut r.icons, &cells, page, dx, &selected, slot);
        let n = desk_grid::pages_of(&self.order).len();
        if n > 1 {
            for i in 0..n {
                let cx = g.w / 2.0 + (i as f32 - (n as f32 - 1.0) / 2.0) * 14.0;
                let on = i == page;
                cv.circle(cx, g.dots_y, if on { 3.6 } else { 2.6 }, if on { BZ_ACCENT } else { BZ_TEXT2 }, 1.0);
            }
        }
        let side = (desk_grid::ICON_D * cv.s.max(1.0)).round().max(2.0) as u32;
        let overlays: Vec<(f32, f32, String)> = hits
            .iter()
            .filter_map(|h| {
                let cell = cells.iter().find(|c| c.key == h.key)?;
                if !cell.path.to_ascii_lowercase().ends_with(".png") {
                    return None;
                }
                Some((h.x + h.w * 0.5, h.y + desk_grid::ICON_DY, cell.path.clone()))
            })
            .collect();
        for (cx, cy, path) in overlays {
            self.blit_thumb(cv, &path, cx, cy, side);
        }
        if let Some((key, x, y)) = self.drag.clone() {
            let name = self.label_of(&key);
            cv.txt_c(&mut r.fonts.med, x, y, 14.0, &name, BZ_TEXT, 1.0);
        }
        self.grid_hits = hits;
        self.live_hits.clear();
    }

    fn paint_live(&mut self, cv: &mut Cv, r: &mut super::Res) {
        let apps = self.app_nodes();
        let (folders, files, bytes) = self.counts();
        let today = today_utc();
        let kids = |path: &str| desk_fs::open_dir(Path::new(path)).nodes;
        let flat = desk_live::flatten(&self.live, &self.desk.nodes, &apps, &kids, today);
        let selected = self.selected.clone();
        let hits = desk_live::draw(cv, &mut r.fonts, &mut r.icons, &self.live, &flat, &selected, 0.0, folders, files, bytes);
        if self.live.view == LiveView::Icons {
            let px = self.live.icon_px.max(1.0);
            let side = (px * cv.s.max(1.0)).round().max(2.0) as u32;
            let rh = desk_live::row_h(&self.live);
            let specs: Vec<(f32, f32, String)> = hits
                .iter()
                .filter_map(|h| {
                    if h.h + 1.0 < rh {
                        return None;
                    }
                    let node = self.desk.nodes.iter().find(|n| n.key == h.key)?;
                    if !node.path.to_ascii_lowercase().ends_with(".png") {
                        return None;
                    }
                    Some((h.x + h.w * 0.5, h.y + 4.0 + px * 0.5, node.path.clone()))
                })
                .collect();
            for (cx, cy, path) in specs {
                self.blit_thumb(cv, &path, cx, cy, side);
            }
        }
        let row_h = desk_live::row_h(&self.live);
        let rows_h = flat.rows.len() as f32 * row_h;
        let view_h = (cv.h() - super::BAR_H - super::GEST_H - STATUS_H - 72.0).max(1.0);
        self.max_scroll = (rows_h - view_h).max(0.0);
        self.live.scroll = self.live.scroll.clamp(0.0, self.max_scroll);
        self.paint_views(cv, r);
        self.live_hits = hits;
        self.grid_hits.clear();
    }

    fn paint_views(&self, cv: &mut Cv, r: &mut super::Res) {
        let w = cv.w();
        let y = cv.h() - super::GEST_H - STATUS_H;
        let bw = 74.0;
        let x0 = w - 8.0 - bw * 3.0;
        cv.rect(x0 - 4.0, y, bw * 3.0 + 8.0, STATUS_H, BZ_BG, 1.0);
        let labels = [("Значки", LiveView::Icons), ("Компактно", LiveView::Compact), ("Дерево", LiveView::Tree)];
        for (i, (label, view)) in labels.iter().enumerate() {
            let x = x0 + bw * i as f32;
            if *view == self.live.view {
                cv.rr(x + 2.0, y + 2.0, bw - 4.0, STATUS_H - 4.0, 8.0, BZ_ON, 1.0);
            }
            cv.txt_fit_c(&mut r.fonts.med, x + bw * 0.5, y + STATUS_H * 0.5, 11.0, label, bw - 6.0, BZ_TEXT, 1.0);
        }
    }

    fn paint_rename(&self, cv: &mut Cv, r: &mut super::Res) {
        let Some(ren) = &self.rename else { return };
        let (x, y, w, h) = self.rename_card();
        cv.shadow(x, y + 2.0, w, h, 12.0, 3.0);
        cv.rr(x, y, w, h, 12.0, BZ_TILE, 1.0);
        cv.txt(&mut r.fonts.med, x + 16.0, y + 28.0, 16.0, "Переименовать", BZ_TEXT, 1.0);
        let shown = format!("{}{}", ren.buf, ren.preedit);
        cv.rr(x + 16.0, y + 48.0, w - 32.0, 40.0, 8.0, BZ_BG, 1.0);
        cv.txt_fit(&mut r.fonts.reg, x + 24.0, y + 68.0, 16.0, &shown, w - 48.0, BZ_TEXT, 1.0);
        let mid = x + w * 0.5;
        cv.txt_c(&mut r.fonts.med, x + w * 0.25, y + h - 28.0, 16.0, "Отмена", BZ_TEXT2, 1.0);
        cv.txt_c(&mut r.fonts.med, mid + w * 0.25, y + h - 28.0, 16.0, "Готово", BZ_ACCENT, 1.0);
    }

    fn paint_props(&self, cv: &mut Cv, r: &mut super::Res) {
        let Some(text) = &self.props else { return };
        let (x, y, w, h) = self.props_card();
        cv.shadow(x, y + 2.0, w, h, 12.0, 3.0);
        cv.rr(x, y, w, h, 12.0, BZ_TILE, 1.0);
        let mut cy = y + 28.0;
        for line in text.lines() {
            cv.txt_fit(&mut r.fonts.reg, x + 16.0, cy, 14.0, line, w - 32.0, BZ_TEXT, 1.0);
            cy += 22.0;
        }
        cv.txt_c(&mut r.fonts.med, x + w * 0.5, y + h - 24.0, 15.0, "Закрыть", BZ_ACCENT, 1.0);
    }

    fn paint_toast(&self, cv: &mut Cv, r: &mut super::Res) {
        if self.toast.is_empty() {
            return;
        }
        let w = cv.w();
        let y = cv.h() - super::GEST_H - 48.0;
        cv.rr(24.0, y, w - 48.0, 36.0, 18.0, BZ_TEXT, 0.92);
        cv.txt_fit_c(&mut r.fonts.med, w * 0.5, y + 18.0, 14.0, &self.toast, w - 72.0, WHITE, 1.0);
    }

    fn classify(&self, x: f32, y: f32) -> Grab {
        if self.rename.is_some() {
            return self.rename_grab(x, y);
        }
        if self.props.is_some() {
            return Grab::Props;
        }
        if self.input.select_on() {
            if self.sel_exit(x, y) {
                return Grab::ExitSel;
            }
            if let Some(g) = self.action_grab(x, y) {
                return g;
            }
        }
        if self.menu.is_some() {
            if self.inside_menu(x, y) {
                return Grab::Menu;
            }
            return Grab::MenuDismiss;
        }
        if let Some(v) = self.view_at(x, y) {
            return Grab::View(v);
        }
        if let Some(i) = self.page_at(x, y) {
            return Grab::Page(i);
        }
        Grab::Content
    }

    fn rename_grab(&self, x: f32, y: f32) -> Grab {
        let (cx, cy, w, h) = self.rename_card();
        if x < cx || x >= cx + w || y < cy || y >= cy + h {
            return Grab::CancelRename;
        }
        if y >= cy + h - 48.0 {
            if x < cx + w * 0.5 {
                return Grab::CancelRename;
            }
            return Grab::CommitRename;
        }
        Grab::Hold
    }

    fn rename_card(&self) -> (f32, f32, f32, f32) {
        let (sw, sh) = self.screen;
        (24.0, sh * 0.32, (sw - 48.0).max(0.0), 168.0)
    }

    fn props_card(&self) -> (f32, f32, f32, f32) {
        let (sw, sh) = self.screen;
        (24.0, sh * 0.28, (sw - 48.0).max(0.0), 220.0)
    }

    fn sel_exit(&self, x: f32, y: f32) -> bool {
        let y0 = super::BAR_H;
        y >= y0 && y < y0 + 48.0 && x > self.screen.0 * 0.45
    }

    fn action_grab(&self, x: f32, y: f32) -> Option<Grab> {
        let y0 = self.screen.1 - super::GEST_H - 56.0;
        if y < y0 || y >= y0 + 56.0 {
            return None;
        }
        if x < self.screen.0 * 0.5 {
            Some(Grab::CopySel)
        } else {
            Some(Grab::MoreSel)
        }
    }

    fn view_at(&self, x: f32, y: f32) -> Option<LiveView> {
        if self.mode != Mode::Live {
            return None;
        }
        let y0 = self.screen.1 - super::GEST_H - STATUS_H;
        if y < y0 || y >= y0 + STATUS_H {
            return None;
        }
        let bw = 74.0;
        let x0 = self.screen.0 - 8.0 - bw * 3.0;
        if x < x0 {
            return None;
        }
        let i = ((x - x0) / bw) as usize;
        [LiveView::Icons, LiveView::Compact, LiveView::Tree].get(i).copied()
    }

    fn page_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.mode != Mode::Grid {
            return None;
        }
        let n = desk_grid::pages_of(&self.order).len();
        if n <= 1 {
            return None;
        }
        let g = super::home_layout::grid_geom(self.screen.0, self.screen.1);
        if (y - g.dots_y).abs() > 18.0 {
            return None;
        }
        for i in 0..n {
            let cx = self.screen.0 / 2.0 + (i as f32 - (n as f32 - 1.0) / 2.0) * 14.0;
            if (x - cx).abs() <= 12.0 {
                return Some(i);
            }
        }
        None
    }

    fn inside_menu(&self, x: f32, y: f32) -> bool {
        let Some(menu) = &self.menu else { return false };
        let p = panel_for(menu, self.screen.0, self.screen.1);
        x >= p.x && x < p.x + p.w && y >= p.y && y < p.y + p.h
    }

    fn hit_key(&self, x: f32, y: f32) -> String {
        if self.mode == Mode::Grid {
            for h in &self.grid_hits {
                if x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h {
                    return h.key.clone();
                }
            }
        } else {
            for h in &self.live_hits {
                if x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h {
                    return h.key.clone();
                }
            }
        }
        String::new()
    }

    fn finish_page(&mut self) {
        if self.mode != Mode::Grid {
            self.page_dx = 0.0;
            return;
        }
        if self.down_key.is_empty() && self.page_dx.abs() > 48.0 {
            let n = desk_grid::pages_of(&self.order).len();
            if self.page_dx < 0.0 && self.page + 1 < n {
                self.page += 1;
            }
            if self.page_dx > 0.0 && self.page > 0 {
                self.page -= 1;
            }
        }
        self.page_dx = 0.0;
    }

    fn apply(&mut self, evts: Vec<Evt>, now: Instant) {
        for ev in evts {
            let opening = matches!(ev, Evt::Long { .. } | Evt::Right { .. } | Evt::Empty { right: true, .. });
            if self.menu.is_some() && !opening {
                continue;
            }
            self.one(ev);
        }
        self.take_toast(now);
    }

    fn one(&mut self, ev: Evt) {
        match ev {
            Evt::Tap { key } => self.activate(&key),
            Evt::Long { key, .. } | Evt::Right { key, .. } => self.open_menu_for(&key),
            Evt::Empty { right, .. } => {
                if right {
                    self.open_menu_for("");
                }
            }
            Evt::SelectAdd { key } => self.toggle_sel(&key),
            Evt::Drag { key, x, y, up } => self.on_drag(key, x, y, up),
            Evt::Pinch { px } | Evt::ZoomWheel { px } => self.set_px(px),
            Evt::Scroll { dy } => self.on_scroll(dy),
            Evt::Hover { .. } => {}
        }
    }

    fn on_drag(&mut self, key: String, x: f32, y: f32, up: bool) {
        if self.menu.is_some() {
            return;
        }
        self.drag = Some((key.clone(), x, y));
        if self.mode == Mode::Grid {
            let pages = desk_grid::pages_of(&self.order);
            let page = pages.get(self.page).map(|p| p.as_slice()).unwrap_or(&[]);
            self.drop_slot = desk_grid::hit(self.screen.0, self.screen.1, page, 0.0, x, y);
        }
        if up {
            self.finish_drag(&key, x, y);
            self.drag = None;
            self.drop_slot = None;
        }
    }

    fn finish_drag(&mut self, key: &str, x: f32, y: f32) {
        if self.mode != Mode::Grid {
            return;
        }
        let mut pages = desk_grid::pages_of(&self.order);
        let from_page = self.page.min(pages.len().saturating_sub(1));
        let Some(from_i) = pages.get(from_page).and_then(|p| p.iter().position(|k| k == key)) else {
            return;
        };
        let page = pages.get(from_page).cloned().unwrap_or_default();
        let Some(slot) = desk_grid::hit(self.screen.0, self.screen.1, &page, 0.0, x, y) else {
            return;
        };
        if slot == from_i {
            return;
        }
        desk_grid::move_cell(&mut pages, from_page, from_i, from_page, slot);
        self.order = pages.into_iter().flatten().collect();
        self.save_order();
    }

    fn on_scroll(&mut self, dy: f32) {
        if self.mode != Mode::Live {
            return;
        }
        if self.finger.is_some() {
            if !self.scroll_set {
                self.scroll_origin = self.live.scroll;
                self.scroll_set = true;
            }
            self.live.scroll = (self.scroll_origin - dy).clamp(0.0, self.max_scroll.max(0.0));
        } else {
            self.live.scroll = (self.live.scroll + dy).clamp(0.0, self.max_scroll.max(0.0));
        }
    }

    fn set_px(&mut self, px: f32) {
        if self.mode != Mode::Live {
            return;
        }
        self.live.icon_px = px;
        self.scroll_set = false;
        self.live.rescale(px, self.screen.0);
    }

    /// Пишет вид, масштаб и прокрутку, только если они изменились. Зовётся в конце жеста.
    fn save_live(&mut self) {
        if self.mode != Mode::Live {
            return;
        }
        let txt = desk_live::state_to_text(&self.live);
        if txt == self.live_saved {
            return;
        }
        if let Some(parent) = self.live_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&self.live_path, &txt).is_ok() {
            self.live_saved = txt;
        }
    }

    fn activate(&mut self, key: &str) {
        if self.mode == Mode::Live {
            let toggle = self.live_hits.iter().find(|h| h.key == key).is_some_and(|h| h.toggle);
            if toggle || (self.live.view == LiveView::Tree && self.node_clone(key).is_some_and(|n| n.is_dir)) {
                if let Some(n) = self.node_clone(key) {
                    self.live.toggle_expand(&n.path);
                }
                return;
            }
        }
        if let Some(i) = self.app_index(key) {
            self.effects.push(Effect::Launch(i));
            return;
        }
        if let Some(n) = self.node_clone(key) {
            let argv = mime_open::argv_open(&n.path, n.is_dir, None);
            self.effects.push(Effect::Spawn(argv));
        }
    }

    fn open_menu_for(&mut self, key: &str) {
        self.menu_parent = None;
        if key.is_empty() {
            self.target.clear();
            self.menu = Some(ctxmenu::menu_empty(!self.desk.clip.is_empty()));
            return;
        }
        self.target = key.to_string();
        if self.input.select_on() && self.selected.len() > 1 && self.selected.iter().any(|k| k == key) {
            self.menu = Some(ctxmenu::menu_multi(self.selected.len()));
            return;
        }
        if key.starts_with("app:") {
            self.menu = Some(ctxmenu::menu_app());
            return;
        }
        let dir = self.node_clone(key).is_some_and(|n| n.is_dir);
        if dir {
            self.menu = Some(ctxmenu::menu_folder(!self.desk.clip.is_empty()));
        } else {
            self.menu = Some(ctxmenu::menu_file("", !self.desk.clip.is_empty()));
        }
    }

    fn menu_tap(&mut self, x: f32, y: f32) {
        let Some(menu) = self.menu.clone() else { return };
        let panel = panel_for(&menu, self.screen.0, self.screen.1);
        let Some(hit) = ctxmenu::hit_at(&menu, &panel, x, y) else {
            self.menu = None;
            self.menu_parent = None;
            return;
        };
        match hit {
            Hit::Item(id) => {
                if item_enabled(&menu, id) {
                    self.on_item(id);
                }
            }
            Hit::Color(c) => {
                if let Some(p) = self.target_path() {
                    self.run(Cmd::SetColor { path: p, color: Some(c) });
                }
                self.menu = None;
                self.menu_parent = None;
            }
            Hit::ColorOther => {
                if let Some(p) = self.target_path() {
                    self.run(Cmd::SetColor { path: p, color: None });
                }
                self.menu = None;
                self.menu_parent = None;
            }
            Hit::CloseSel => {
                self.input.set_select(false);
                self.selected.clear();
            }
        }
    }

    fn on_item(&mut self, id: &str) {
        if id == "openwith" {
            let names: Vec<String> = self.sorted_apps().iter().map(|a| a.name.clone()).collect();
            self.menu_parent = self.menu.take();
            self.menu = Some(ctxmenu::openwith_menu(&names));
            return;
        }
        if let Some(i) = ctxmenu::openwith_index(id) {
            self.open_with(i);
            self.menu = None;
            self.menu_parent = None;
            return;
        }
        if let Some(sub) = ctxmenu::submenu(id) {
            self.menu_parent = self.menu.take();
            self.menu = Some(sub);
            return;
        }
        match id {
            "copy" => self.run(Cmd::Copy(self.act_paths())),
            "cut" => self.run(Cmd::Cut(self.act_paths())),
            "paste" => self.run(Cmd::Paste),
            "trash" => self.run(Cmd::Trash(self.act_paths())),
            "delete" => self.run(Cmd::Delete(self.act_paths())),
            "duplicate" => {
                if let Some(p) = self.act_paths().into_iter().next() {
                    self.run(Cmd::Duplicate(p));
                }
            }
            "rename" => self.begin_rename(),
            "refresh" => self.run(Cmd::Reload),
            "all" => {
                self.selected = self.order.clone();
                self.input.set_select(true);
            }
            "invert" => self.invert(),
            "open" | "openwith-other" => {
                let key = self.target.clone();
                self.activate(&key);
            }
            "open-fm" | "open-desk" => {
                let path = self.target_path().unwrap_or_else(|| self.desk.root.display().to_string());
                self.effects.push(Effect::Spawn(vec!["dolphin".into(), path]));
            }
            "terminal" => {
                let path = self.target_dir();
                self.effects.push(Effect::Spawn(vec!["konsole".into(), "--workdir".into(), path]));
            }
            "settings" => self.effects.push(Effect::Settings),
            "wall" => self.note("Обои задаются в настройках"),
            "unpin" => self.unpin(),
            "about" | "props" => self.show_props(),
            "copy-path" => self.copy_path_toast(),
            "move-new" => self.note("Перенос в новую папку ещё не собран"),
            "new-dir" => {
                let n = fresh(&self.desk.root, "Новая папка");
                self.run(Cmd::Mkdir(n));
            }
            "new-txt" => {
                let n = fresh(&self.desk.root, "Текстовый документ.txt");
                self.run(Cmd::NewFile { name: n, body: String::new() });
            }
            "new-file" => {
                let n = fresh(&self.desk.root, "Новый файл");
                self.run(Cmd::NewFile { name: n, body: String::new() });
            }
            "new-link" => {
                let n = fresh(&self.desk.root, "Ссылка.desktop");
                self.run(Cmd::NewFile { name: n, body: LINK_BODY.into() });
            }
            "sort-name" => self.set_sort(SortKey::Name),
            "sort-type" => self.set_sort(SortKey::Type),
            "sort-date" => self.set_sort(SortKey::Date),
            "sort-size" => self.set_sort(SortKey::Size),
            _ => {}
        }
        self.menu = None;
        self.menu_parent = None;
    }

    fn sorted_apps(&self) -> Vec<&DeskApp> {
        let mut apps: Vec<&DeskApp> = self.apps.iter().collect();
        apps.sort_by_key(|a| a.name.to_lowercase());
        apps
    }

    /// Открыть цель выбранным приложением (индекс в подменю, оно отсортировано по имени).
    fn open_with(&mut self, i: usize) {
        let Some(n) = self.node_clone(&self.target) else { return };
        let Some(exec) = self.sorted_apps().get(i).map(|a| a.exec.clone()) else { return };
        let argv = mime_open::argv_open(&n.path, n.is_dir, Some(&exec));
        self.effects.push(Effect::Spawn(argv));
    }

    fn set_sort(&mut self, key: SortKey) {
        self.live.sort = key;
        self.live.asc = true;
        self.run(Cmd::Sort(key));
    }

    fn run(&mut self, cmd: Cmd) {
        let sort = matches!(cmd, Cmd::Sort(_));
        if let Err(e) = desk_fs::exec(&mut self.desk, &self.trash, cmd) {
            if self.desk.toast.is_empty() {
                self.desk.toast = e;
            }
        }
        self.pngs.clear();
        self.png_miss.clear();
        if sort {
            self.adopt_sorted();
        } else {
            self.sync_order();
        }
        self.take_toast(Instant::now());
        self.save_order();
    }

    fn adopt_sorted(&mut self) {
        let apps: Vec<String> = self.order.iter().filter(|k| k.starts_with("app:")).cloned().collect();
        self.order = self.desk.order.clone();
        for key in apps {
            if !self.order.iter().any(|k| k == &key) {
                self.order.push(key);
            }
        }
        self.order.retain(|k| !self.hidden.contains(k));
        self.clamp_page();
    }

    fn sync_order(&mut self) {
        if self.mode == Mode::Android {
            return;
        }
        let live = self.live_keys();
        self.order = desk_fs::merge_order(&self.order, &live);
        self.order.retain(|k| !self.hidden.contains(k));
        self.selected.retain(|k| self.order.iter().any(|o| o == k));
        self.clamp_page();
    }

    fn live_keys(&self) -> Vec<String> {
        let mut v: Vec<String> = self.desk.nodes.iter().map(|n| n.key.clone()).collect();
        if self.show_apps {
            for a in &self.apps {
                let k = format!("app:{}", a.id);
                if !self.hidden.contains(&k) {
                    v.push(k);
                }
            }
        }
        v
    }

    fn clamp_page(&mut self) {
        let n = desk_grid::pages_of(&self.order).len();
        if self.page >= n {
            self.page = n.saturating_sub(1);
        }
    }

    fn save_order(&self) {
        if self.mode == Mode::Android {
            return;
        }
        desk_fs::save_order(&self.order_path, &self.order);
    }

    fn take_toast(&mut self, now: Instant) {
        if !self.desk.toast.is_empty() {
            self.toast = std::mem::take(&mut self.desk.toast);
            self.toast_until = Some(now + Duration::from_secs(2));
        }
    }

    fn note(&mut self, text: &str) {
        self.toast = text.to_string();
        self.toast_until = Some(Instant::now() + Duration::from_secs(2));
    }

    fn act_paths(&self) -> Vec<String> {
        if self.input.select_on() && !self.selected.is_empty() {
            return self.file_paths(&self.selected);
        }
        self.file_paths(std::slice::from_ref(&self.target))
    }

    fn file_paths(&self, keys: &[String]) -> Vec<String> {
        keys.iter().filter_map(|k| self.node_clone(k).map(|n| n.path)).collect()
    }

    fn target_path(&self) -> Option<String> {
        self.node_clone(&self.target).map(|n| n.path)
    }

    fn target_dir(&self) -> String {
        match self.node_clone(&self.target) {
            Some(n) if n.is_dir => n.path,
            Some(n) => Path::new(&n.path).parent().map(|p| p.display().to_string()).unwrap_or_else(|| self.desk.root.display().to_string()),
            None => self.desk.root.display().to_string(),
        }
    }

    fn begin_rename(&mut self) {
        let key = if !self.target.is_empty() {
            self.target.clone()
        } else {
            self.selected.first().cloned().unwrap_or_default()
        };
        let Some(n) = self.node_clone(&key) else { return };
        self.rename = Some(Rename { path: n.path, buf: n.name, preedit: String::new() });
    }

    fn commit_rename(&mut self) {
        let Some(r) = self.rename.take() else { return };
        let name = r.buf.trim().to_string();
        if name.is_empty() {
            self.note("Пустое имя");
            return;
        }
        self.run(Cmd::Rename { path: r.path, new_name: name });
    }

    fn invert(&mut self) {
        let mut next = Vec::new();
        for k in &self.order {
            if !self.selected.iter().any(|s| s == k) {
                next.push(k.clone());
            }
        }
        self.selected = next;
        self.input.set_select(true);
    }

    fn toggle_sel(&mut self, key: &str) {
        if let Some(i) = self.selected.iter().position(|k| k == key) {
            self.selected.remove(i);
        } else if !key.is_empty() {
            self.selected.push(key.to_string());
        }
    }

    fn unpin(&mut self) {
        if !self.target.starts_with("app:") {
            return;
        }
        self.hidden.insert(self.target.clone());
        desk_fs::save_order(&self.hidden_path, &self.hidden.iter().cloned().collect::<Vec<_>>());
        self.order.retain(|k| k != &self.target);
        self.sync_order();
    }

    fn show_props(&mut self) {
        if let Some(a) = self.apps.iter().find(|a| format!("app:{}", a.id) == self.target) {
            self.props = Some(format!("{}\n{}", a.name, a.id));
            return;
        }
        if let Some(n) = self.node_clone(&self.target) {
            let size = if n.is_dir {
                format!("{} объектов", n.children)
            } else {
                desk_fs::human_size(n.size)
            };
            self.props = Some(format!("{}\n{}\n{}\n{}", n.name, n.path, size, n.mime));
        }
    }

    fn copy_path_toast(&mut self) {
        if let Some(p) = self.target_path() {
            self.note(&format!("Путь: {p}"));
        }
    }

    fn node_clone(&self, key: &str) -> Option<Node> {
        self.desk.nodes.iter().find(|n| n.key == key).cloned()
    }

    fn app_index(&self, key: &str) -> Option<usize> {
        let id = key.strip_prefix("app:")?;
        self.apps.iter().find(|a| a.id == id).map(|a| a.index)
    }

    fn cells(&self) -> Vec<Cell> {
        let mut out = Vec::new();
        for key in &self.order {
            if let Some(n) = self.desk.nodes.iter().find(|n| &n.key == key) {
                out.push(Cell {
                    key: key.clone(),
                    name: shell_extra::fit_name(&n.name, 24),
                    icon: n.icon.clone(),
                    path: n.path.clone(),
                    is_dir: n.is_dir,
                    is_app: false,
                });
            } else if let Some(a) = self.apps.iter().find(|a| format!("app:{}", a.id) == *key) {
                out.push(Cell {
                    key: key.clone(),
                    name: shell_extra::fit_name(&a.name, 24),
                    icon: a.icon.clone(),
                    path: String::new(),
                    is_dir: false,
                    is_app: true,
                });
            }
        }
        out
    }

    fn app_nodes(&self) -> Vec<Node> {
        if !self.show_apps {
            return Vec::new();
        }
        self.apps
            .iter()
            .filter(|a| !self.hidden.contains(&format!("app:{}", a.id)))
            .map(|a| Node {
                key: format!("app:{}", a.id),
                name: a.name.clone(),
                path: String::new(),
                is_dir: false,
                is_app: true,
                mime: "application/x-desktop".into(),
                icon: a.icon.clone(),
                size: 0,
                mtime: 0,
                color: None,
                children: 0,
            })
            .collect()
    }

    fn counts(&self) -> (usize, usize, u64) {
        let mut folders = 0usize;
        let mut files = 0usize;
        let mut bytes = 0u64;
        for n in &self.desk.nodes {
            if n.is_dir {
                folders += 1;
            } else {
                files += 1;
                bytes = bytes.saturating_add(n.size);
            }
        }
        (folders, files, bytes)
    }

    fn label_of(&self, key: &str) -> String {
        if let Some(n) = self.node_clone(key) {
            return n.name;
        }
        self.apps.iter().find(|a| format!("app:{}", a.id) == key).map(|a| a.name.clone()).unwrap_or_default()
    }

    fn blit_thumb(&mut self, cv: &mut Cv, path: &str, cx: f32, cy: f32, side: u32) {
        let Some(src) = self.png_of(path, side.max(1)) else { return };
        let Some(fit) = super::thumb_cap::fit_cover(src, side, side) else { return };
        let d = fit.width() as f32 / cv.s.max(0.1);
        cv.blit(&fit, cx - d * 0.5, cy - d * 0.5, 1.0);
    }

    fn png_of(&mut self, path: &str, max_px: u32) -> Option<&tiny_skia::Pixmap> {
        if self.png_miss.contains(path) {
            return None;
        }
        if !self.pngs.contains_key(path) {
            let bytes = std::fs::read(path).ok().filter(|b| b.len() <= 4_000_000);
            match bytes.and_then(|b| mime_open::png_thumb(&b, max_px.max(1))) {
                Some(pm) => {
                    self.pngs.insert(path.to_string(), pm);
                }
                None => {
                    self.png_miss.insert(path.to_string());
                    return None;
                }
            }
        }
        self.pngs.get(path)
    }

    fn pose_dir_menu(&mut self) {
        if let Some(n) = self.desk.nodes.iter().find(|n| n.is_dir) {
            self.target = n.key.clone();
            self.menu = Some(ctxmenu::menu_folder(false));
        }
    }

    fn pose_file_menu(&mut self) {
        if let Some(n) = self.desk.nodes.iter().find(|n| !n.is_dir) {
            self.target = n.key.clone();
            self.menu = Some(ctxmenu::menu_file("", false));
        }
    }

    fn expand_first(&mut self) {
        let pick = self
            .desk
            .nodes
            .iter()
            .find(|n| n.is_dir && n.children > 0)
            .or_else(|| self.desk.nodes.iter().find(|n| n.is_dir));
        if let Some(n) = pick {
            let p = n.path.clone();
            if !self.live.expanded.iter().any(|e| e == &p) {
                self.live.toggle_expand(&p);
            }
        }
    }

    fn sync_icon(&mut self) {
        self.input.set_icon(self.live.icon_px);
    }

    fn ms(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.born).as_millis() as u64
    }
}

fn root_for(mode: Mode) -> PathBuf {
    if mode == Mode::Live {
        if let Ok(p) = std::env::var("N9_LIVE_ROOT") {
            return PathBuf::from(p);
        }
    }
    if mode != Mode::Android {
        if let Ok(p) = std::env::var("N9_DESK_DIR") {
            return PathBuf::from(p);
        }
    }
    if mode == Mode::Live {
        if let Ok(h) = std::env::var("HOME") {
            return PathBuf::from(h);
        }
    }
    if mode == Mode::Grid {
        if let Ok(h) = std::env::var("HOME") {
            return PathBuf::from(h).join("Desktop");
        }
    }
    PathBuf::from("/n9-missing-desktop")
}

fn trash_for() -> PathBuf {
    if let Ok(p) = std::env::var("N9_TRASH") {
        return PathBuf::from(p);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".local/share/Trash")
}

fn panel_for(menu: &Menu, w: f32, h: f32) -> ctxmenu::Panel {
    let content = ctxmenu::row_geom(menu).last().map(|g| g.y + g.h + 8.0).unwrap_or(48.0);
    let nrows = ((content - 16.0) / 48.0).ceil().max(1.0) as usize;
    ctxmenu::panel(w, h, nrows)
}

fn menu_max_scroll(menu: &Menu, w: f32, h: f32) -> f32 {
    let content = ctxmenu::row_geom(menu).last().map(|g| g.y + g.h + 8.0).unwrap_or(0.0);
    let panel = panel_for(menu, w, h);
    (content - panel.h).max(0.0)
}

fn item_enabled(menu: &Menu, id: &str) -> bool {
    menu.rows.iter().any(|r| matches!(r, ctxmenu::Row::Item(it) if it.id == id && it.enabled))
}

fn fresh(root: &Path, base: &str) -> String {
    if !root.join(base).exists() {
        return base.to_string();
    }
    let (stem, ext) = match base.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && !base.starts_with('.') => (s.to_string(), format!(".{e}")),
        _ => (base.to_string(), String::new()),
    };
    for i in 2..1000 {
        let n = format!("{stem} {i}{ext}");
        if !root.join(&n).exists() {
            return n;
        }
    }
    format!("{stem}-{}", std::process::id())
}


fn today_utc() -> (i32, u32, u32) {
    let t = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return (1970, 1, 1);
    }
    (tm.tm_year + 1900, (tm.tm_mon as u32) + 1, tm.tm_mday as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("n9host-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn app(id: &str, name: &str) -> App {
        crate::apps::parse_desktop(
            &format!("[Desktop Entry]\nType=Application\nName={name}\nExec=/usr/bin/{id}\nIcon={id}\n"),
            id,
        )
        .expect("desktop")
    }

    #[test]
    fn openwith_spawns_chosen_app_with_path() {
        let root = scratch("ow");
        std::fs::write(root.join("a.txt"), b"hi").unwrap();
        let mut h = Host::at(
            Mode::Grid,
            &root,
            &root.join("trash"),
            &root.join("ord.txt"),
            &root.join("hid.txt"),
            &[app("zed", "Zed"), app("kate", "Kate")],
            true,
        );
        let key = h.desk.nodes.iter().find(|n| n.name == "a.txt").unwrap().key.clone();
        h.open_menu_for(&key);
        h.on_item("openwith");
        let m = h.menu.clone().unwrap();
        assert!(m.rows.iter().any(|r| matches!(r, ctxmenu::Row::Item(i) if i.id == "ow0" && i.label == "Kate")));
        h.on_item("ow0");
        assert!(h.menu.is_none());
        match h.take_effects().pop() {
            Some(Effect::Spawn(argv)) => {
                assert_eq!(argv[0], "/usr/bin/kate");
                assert!(argv.iter().any(|a| a.ends_with("a.txt")));
            }
            _ => panic!("ожидался запуск"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_menu_copy_paste_roundtrip() {
        let root = scratch("cp");
        std::fs::write(root.join("a.txt"), b"hi").unwrap();
        let mut h = Host::at(Mode::Grid, &root, &root.join("trash"), &root.join("o.txt"), &root.join("h.txt"), &[], false);
        let key = h.desk.nodes.iter().find(|n| n.name == "a.txt").unwrap().key.clone();
        h.open_menu_for(&key);
        h.on_item("copy");
        h.open_menu_for(&key);
        let m = h.menu.clone().unwrap();
        assert!(m.rows.iter().any(|r| matches!(r, ctxmenu::Row::Item(i) if i.id == "paste" && i.enabled)));
        h.on_item("paste");
        assert!(h.desk.nodes.len() >= 2, "вставка создала копию");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn android_does_not_watch_or_take_keys() {
        let h = Host::at(Mode::Android, Path::new("/n9-missing-desktop"), Path::new("/tmp"), Path::new("/tmp/n9-no-ord"), Path::new("/tmp/n9-no-hid"), &[], false);
        assert!(!h.engaged());
        assert!(h.watch.is_none());
        assert!(h.order.is_empty());
    }

    #[test]
    fn files_precede_apps_and_trash_stays_in_base() {
        let root = scratch("order");
        std::fs::write(root.join("b.txt"), b"hi").unwrap();
        std::fs::create_dir(root.join("A")).unwrap();
        let trash = root.join("trash");
        let mut h = Host::at(
            Mode::Grid,
            &root,
            &trash,
            &root.join("ord.txt"),
            &root.join("hid.txt"),
            &[app("firefox", "Firefox")],
            true,
        );
        let file_at = h.order.iter().position(|k| k.starts_with("file:")).unwrap();
        let app_at = h.order.iter().position(|k| k.starts_with("app:")).unwrap();
        assert!(file_at < app_at);
        let path = h.desk.nodes.iter().find(|n| n.name == "b.txt").unwrap().path.clone();
        let key = h.desk.nodes.iter().find(|n| n.name == "b.txt").unwrap().key.clone();
        h.target = key;
        assert!(h.key(true, false, false, false, "c"));
        assert_eq!(h.desk.clip.len(), 1);
        h.run(Cmd::Trash(vec![path]));
        assert!(!root.join("b.txt").exists());
        assert!(trash.join("files").read_dir().unwrap().next().is_some());
        h.menu = Some(ctxmenu::menu_empty(false));
        assert!(h.back());
        assert!(h.menu.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn live_pinch_persists_and_reloads() {
        let root = scratch("livepinch");
        for i in 0..30 {
            std::fs::write(root.join(format!("f{i:02}.txt")), b"x").unwrap();
        }
        let ord = root.join("ord.txt");
        let hid = root.join("hid.txt");
        let mut h = Host::at(Mode::Live, &root, &root.join("t"), &ord, &hid, &[], false);
        assert_eq!(desk_live::columns(&h.live, h.screen.0), 4);
        let t0 = Instant::now();
        // два пальца: 100 dp между ними, раздвигаем до 200 -> значок x2 (колонок меньше)
        let sc = (393.0, 851.0);
        h.pointer_down(1, 100.0, 300.0, t0, sc);
        h.pointer_down(2, 200.0, 300.0, t0, sc);
        h.pointer_move(2, 300.0, 300.0, t0);
        assert!(h.live.icon_px > 90.0 && h.live.icon_px <= 96.0, "{}", h.live.icon_px);
        assert!(desk_live::columns(&h.live, h.screen.0) < 4);
        h.pointer_up(2, t0);
        h.pointer_up(1, t0);
        let saved = std::fs::read_to_string(root.join("desktop-live.txt")).unwrap();
        assert!(saved.contains("px_icons=96.0"), "{saved}");
        let h2 = Host::at(Mode::Live, &root, &root.join("t"), &ord, &hid, &[], false);
        assert_eq!(h2.live.icon_px, 96.0);
        assert_eq!(h2.input.icon_px(), 96.0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
