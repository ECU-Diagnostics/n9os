//! Списки «Избранное / Недавние / Контакты» и нижняя панель с кнопкой набора.
//! Геометрия `draw_nav` / `hit_nav` общая с экраном набора.

use crate::canvas::{Gfx, Ptr};
use crate::store::{format_number, format_when, CallDir, Store};
use crate::theme::{
    self, icon, ACTIVE, BG, MISSED, ON_ACTIVE, ON_PRIMARY, PRIMARY, SURFACE, TEXT, TEXT2, TILE,
};

pub const NAV_H: f32 = 76.0;

const CONTENT_Y: f32 = 100.0;
const ROW_H: f32 = 72.0;
const CELL_H: f32 = 118.0;
const GRID_INSET: f32 = 8.0;
const FAV_R: f32 = 36.0;
const FAV_TOP: f32 = 8.0;
const AV_R: f32 = 22.0;
const AV_CX: f32 = 40.0;
const TEXT_X: f32 = 76.0;
/// Чтобы последняя строка поднималась выше круглой кнопки набора.
const BOTTOM_PAD: f32 = 48.0;
const SCROLL_SLOP: f32 = 8.0;
const FAB_R: f32 = 28.0;
/// Центр кнопки набора над нижней панелью (не закрывает вкладку «Набор»).
const FAB_DY: f32 = 36.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavItem {
    Favorites,
    Recents,
    Contacts,
    Pad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Favorites,
    Recents,
    Contacts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListAction {
    None,
    Call(String),
    Nav(NavItem),
    /// Номер внутри. В stderr его не печатать.
    Block(String),
    Unblock(String),
    Copy(String),
}

#[derive(Clone, Copy, Default)]
struct Press {
    active: bool,
    on_nav: bool,
    scrolling: bool,
    y0: f32,
    scroll0: f32,
}

/// Высота пункта меню. Ниже 48 dp палец не попадает.
const MENU_ITEM_H: f32 = 48.0;
const MENU_W: f32 = 220.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKind {
    Block,
    Unblock,
    Copy,
}

struct RowMenu {
    number: String,
    /// Точка нажатия до прижатия меню к краям экрана.
    ax: f32,
    ay: f32,
    blocked: bool,
}

#[derive(Clone, Copy, Debug)]
struct MenuZone {
    label: &'static str,
    kind: MenuKind,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

pub struct ListsUi {
    pub tab: Tab,
    pub scroll: f32,
    max_scroll: f32,
    w: f32,
    h: f32,
    synced: Tab,
    press: Press,
    menu: Option<RowMenu>,
    /// Отпускание после удержания не выбирает пункт под пальцем.
    swallow_up: bool,
}

impl ListsUi {
    pub fn new() -> Self {
        Self {
            tab: Tab::Recents,
            scroll: 0.0,
            max_scroll: 0.0,
            w: n9_gfx::panel::dump_logical().0,
            h: n9_gfx::panel::dump_logical().1,
            synced: Tab::Recents,
            press: Press::default(),
            menu: None,
            swallow_up: false,
        }
    }

    pub fn draw(&mut self, g: &mut Gfx<'_, '_>, store: &Store) {
        self.w = g.w_dp();
        self.h = g.h_dp();
        self.sync_tab();
        self.update_max(store);

        g.clear(BG);
        match self.tab {
            Tab::Favorites => self.draw_favorites(g, store),
            Tab::Recents => self.draw_recents(g, store),
            Tab::Contacts => self.draw_contacts(g, store),
        }
        g.round_rect(0.0, 0.0, self.w, CONTENT_Y, 0.0, BG);
        g.title(24.0, 48.0, tab_title(self.tab), 28.0, TEXT);
        draw_nav(g, nav_of(self.tab));
        self.draw_menu(g);
    }

    /// Down/Move/Up в dp. Сдвиг больше 8 dp — прокрутка, не звонок.
    pub fn pointer(&mut self, phase: Ptr, x: f32, y: f32, store: &Store) -> ListAction {
        self.sync_tab();
        self.update_max(store);
        if self.swallow_up && matches!(phase, Ptr::Up) {
            self.swallow_up = false;
            self.press = Press::default();
            return ListAction::None;
        }
        if self.menu.is_some() {
            return self.pointer_menu(phase, x, y);
        }
        match phase {
            Ptr::Down => {
                let on_nav = hit_nav(self.w, self.h, x, y, true).is_some();
                self.press = Press { active: true, on_nav, scrolling: false, y0: y, scroll0: self.scroll };
                ListAction::None
            }
            Ptr::Move => {
                if self.press.active && !self.press.on_nav {
                    let dy = y - self.press.y0;
                    if dy.abs() > SCROLL_SLOP {
                        self.press.scrolling = true;
                    }
                    if self.press.scrolling {
                        let next = self.press.scroll0 - dy;
                        self.scroll = next.clamp(0.0, self.max_scroll);
                    }
                }
                ListAction::None
            }
            Ptr::Up => {
                let scrolling = self.press.scrolling;
                let started_on_nav = self.press.active && self.press.on_nav;
                self.press = Press::default();
                if let Some(nav) = hit_nav(self.w, self.h, x, y, true) {
                    return ListAction::Nav(nav);
                }
                if scrolling || started_on_nav {
                    return ListAction::None;
                }
                self.hit_call(x, y, store).map(ListAction::Call).unwrap_or(ListAction::None)
            }
        }
    }

    pub fn on_scroll(&mut self, dy_dp: f32) {
        self.sync_tab();
        let next = self.scroll + dy_dp;
        self.scroll = next.clamp(0.0, self.max_scroll);
    }

    /// Долгое нажатие: меню строки. Отпускание этого же жеста пункт не выбирает.
    pub fn hold(&mut self, x: f32, y: f32, store: &Store) -> ListAction {
        let action = self.open_menu_at(x, y, store);
        self.swallow_up = true;
        action
    }

    /// Правая кнопка — то же меню, что и долгое нажатие.
    pub fn secondary(&mut self, x: f32, y: f32, store: &Store) -> ListAction {
        let action = self.open_menu_at(x, y, store);
        self.swallow_up = false;
        action
    }

    fn sync_tab(&mut self) {
        if self.tab != self.synced {
            self.synced = self.tab;
            self.scroll = 0.0;
            self.press = Press::default();
            self.menu = None;
            self.swallow_up = false;
        }
    }

    fn update_max(&mut self, store: &Store) {
        let view = (self.h - CONTENT_Y - NAV_H).max(0.0);
        let ch = content_height(self.tab, store);
        self.max_scroll = (ch - view).max(0.0);
        if self.scroll < 0.0 {
            self.scroll = 0.0;
        } else if self.scroll > self.max_scroll {
            self.scroll = self.max_scroll;
        }
    }

    fn draw_favorites(&self, g: &mut Gfx<'_, '_>, store: &Store) {
        let favs = favorite_list(store);
        if favs.is_empty() {
            self.draw_empty(g, "Нет избранных", None);
            return;
        }
        let (inset, col_w) = grid(self.w);
        for (i, c) in favs.iter().enumerate() {
            let top = CONTENT_Y + (i / 3) as f32 * CELL_H - self.scroll;
            if top > self.h || top + CELL_H < 0.0 {
                continue;
            }
            let cx = inset + col_w * ((i % 3) as f32 + 0.5);
            let cy = top + FAV_TOP + FAV_R;
            g.circle(cx, cy, FAV_R, TILE);
            let letter = initial(&c.name, &c.number);
            g.title_center(cx, letter_top(cy, 22.0), &letter, 22.0, TEXT);
            let label = fit(g, &shown_name(&c.name, &c.number), 13.0, (col_w - 8.0).max(0.0), false);
            g.text_center(cx, cy + FAV_R + 8.0, &label, 13.0, TEXT);
        }
    }

    fn draw_recents(&self, g: &mut Gfx<'_, '_>, store: &Store) {
        if store.log.is_empty() {
            self.draw_empty(g, "Нет вызовов", None);
            return;
        }
        for (i, e) in store.log.iter().enumerate() {
            let top = CONTENT_Y + i as f32 * ROW_H - self.scroll;
            if top > self.h || top + ROW_H < 0.0 {
                continue;
            }
            let color = recent_color(e.dir);
            let sub = recent_sub(e.dir, e.ts_ms);
            let dur = log_duration(e.dir, e.duration_s);
            draw_person_row(g, self.w, top, &e.name, &e.number, &sub, color, dur.as_deref());
        }
    }

    fn draw_contacts(&self, g: &mut Gfx<'_, '_>, store: &Store) {
        if store.contacts.is_empty() {
            self.draw_empty(g, "Нет контактов", Some("Положите vCard в каталог contacts"));
            return;
        }
        let items = sorted_contacts(store);
        for (i, c) in items.iter().enumerate() {
            let top = CONTENT_Y + i as f32 * ROW_H - self.scroll;
            if top > self.h || top + ROW_H < 0.0 {
                continue;
            }
            draw_person_row(g, self.w, top, &c.name, &c.number, &format_number(&c.number), TEXT, None);
        }
    }

    fn draw_empty(&self, g: &mut Gfx<'_, '_>, msg: &str, hint: Option<&str>) {
        let cx = self.w * 0.5;
        let mid = CONTENT_Y + (self.h - CONTENT_Y - NAV_H).max(0.0) * 0.5;
        g.text_center(cx, mid - 10.0, msg, 16.0, TEXT);
        if let Some(hint) = hint {
            g.text_center(cx, mid + 18.0, hint, 13.0, TEXT2);
        }
    }

    fn hit_call(&self, x: f32, y: f32, store: &Store) -> Option<String> {
        if x < 0.0 || x >= self.w || y < CONTENT_Y || y >= self.h - NAV_H {
            return None;
        }
        match self.tab {
            Tab::Favorites => {
                let favs = favorite_list(store);
                let i = fav_index_at(favs.len(), self.w, self.scroll, x, y)?;
                Some(favs[i].number.clone())
            }
            Tab::Recents => {
                let i = row_index(y, self.scroll, store.log.len())?;
                Some(store.log[i].number.clone())
            }
            Tab::Contacts => {
                let items = sorted_contacts(store);
                let i = row_index(y, self.scroll, items.len())?;
                Some(items[i].number.clone())
            }
        }
    }

    fn open_menu_at(&mut self, x: f32, y: f32, store: &Store) -> ListAction {
        self.sync_tab();
        self.update_max(store);
        self.press = Press::default();
        let Some(number) = self.row_number_at(x, y, store) else {
            self.menu = None;
            return ListAction::None;
        };
        let blocked = row_blocked(store, &number);
        self.menu = Some(RowMenu { number, ax: x, ay: y, blocked });
        ListAction::None
    }

    fn row_number_at(&self, x: f32, y: f32, store: &Store) -> Option<String> {
        if hit_nav(self.w, self.h, x, y, true).is_some() {
            return None;
        }
        self.hit_call(x, y, store)
    }

    fn pointer_menu(&mut self, phase: Ptr, x: f32, y: f32) -> ListAction {
        match phase {
            Ptr::Down | Ptr::Move => ListAction::None,
            Ptr::Up => {
                self.press = Press::default();
                let action = self.menu_action_at(x, y).unwrap_or(ListAction::None);
                self.menu = None;
                action
            }
        }
    }

    fn menu_action_at(&self, x: f32, y: f32) -> Option<ListAction> {
        let menu = self.menu.as_ref()?;
        let zones = menu_zones(menu, self.w, self.h);
        let hit = zones.iter().find(|z| x >= z.x && x < z.x + z.w && y >= z.y && y < z.y + z.h)?;
        let number = menu.number.clone();
        Some(match hit.kind {
            MenuKind::Block => ListAction::Block(number),
            MenuKind::Unblock => ListAction::Unblock(number),
            MenuKind::Copy => ListAction::Copy(number),
        })
    }

    fn draw_menu(&self, g: &mut Gfx<'_, '_>) {
        let Some(menu) = &self.menu else { return };
        let zones = menu_zones(menu, self.w, self.h);
        let top = zones[0];
        let h = MENU_ITEM_H * zones.len() as f32;
        g.round_rect(top.x, top.y, top.w, h, 16.0, SURFACE);
        for (i, z) in zones.iter().enumerate() {
            if i > 0 {
                g.round_rect(z.x + 12.0, z.y, (z.w - 24.0).max(0.0), 1.0, 0.0, TILE);
            }
            let size = 16.0;
            g.text(z.x + 16.0, z.y + (z.h - size) * 0.5, z.label, size, TEXT);
        }
    }

    fn menu_zones(&self) -> Vec<MenuZone> {
        self.menu.as_ref().map(|m| menu_zones(m, self.w, self.h).to_vec()).unwrap_or_default()
    }
}

fn tab_title(tab: Tab) -> &'static str {
    match tab {
        Tab::Favorites => "Избранное",
        Tab::Recents => "Недавние",
        Tab::Contacts => "Контакты",
    }
}

fn nav_of(tab: Tab) -> NavItem {
    match tab {
        Tab::Favorites => NavItem::Favorites,
        Tab::Recents => NavItem::Recents,
        Tab::Contacts => NavItem::Contacts,
    }
}

pub fn draw_nav(g: &mut Gfx<'_, '_>, selected: NavItem) {
    let w = g.w_dp();
    let h = g.h_dp();
    let y0 = h - NAV_H;
    g.round_rect(0.0, y0, w, NAV_H, 0.0, SURFACE);
    if selected != NavItem::Pad {
        g.round_rect(0.0, y0, w, 1.0, 0.0, TILE);
    }

    let items = [
        (NavItem::Favorites, icon::STAR, "Избранное"),
        (NavItem::Recents, icon::HISTORY, "Недавние"),
        (NavItem::Contacts, icon::PERSON, "Контакты"),
        (NavItem::Pad, icon::DIALPAD, "Набор"),
    ];
    for (i, (item, cp, label)) in items.into_iter().enumerate() {
        let cx = w * (i as f32 * 2.0 + 1.0) / 8.0;
        let on = selected == item;
        let cy = y0 + 25.0;
        if on {
            g.round_rect(cx - 29.0, cy - 13.0, 58.0, 26.0, 13.0, ACTIVE);
        }
        g.icon(cx, cy, cp, 22.0, if on { ON_ACTIVE } else { TEXT2 });
        g.text_center(cx, y0 + 42.0, label, 12.0, if on { TEXT } else { TEXT2 });
    }

    if selected != NavItem::Pad {
        let cx = w - 40.0;
        let cy = h - NAV_H - FAB_DY;
        g.circle(cx, cy, FAB_R, PRIMARY);
        g.icon(cx, cy, icon::DIALPAD, 24.0, ON_PRIMARY);
    }
}

/// Попадание в FAB (если он виден) или в четверть нижней панели.
pub fn hit_nav(w: f32, h: f32, x: f32, y: f32, fab_visible: bool) -> Option<NavItem> {
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    if fab_visible {
        let cx = w - 40.0;
        let cy = h - NAV_H - FAB_DY;
        let dx = x - cx;
        let dy = y - cy;
        if dx * dx + dy * dy <= FAB_R * FAB_R {
            return Some(NavItem::Pad);
        }
    }
    if y >= h - NAV_H && y <= h && x >= 0.0 && x <= w {
        let q = w / 4.0;
        if x < q {
            Some(NavItem::Favorites)
        } else if x < q * 2.0 {
            Some(NavItem::Recents)
        } else if x < q * 3.0 {
            Some(NavItem::Contacts)
        } else {
            Some(NavItem::Pad)
        }
    } else {
        None
    }
}

fn content_height(tab: Tab, store: &Store) -> f32 {
    let n = match tab {
        Tab::Favorites => store.contacts.iter().filter(|c| c.favorite).count(),
        Tab::Recents => store.log.len(),
        Tab::Contacts => store.contacts.len(),
    };
    if n == 0 {
        return 0.0;
    }
    let body = match tab {
        Tab::Favorites => ((n + 2) / 3) as f32 * CELL_H,
        Tab::Recents | Tab::Contacts => n as f32 * ROW_H,
    };
    body + BOTTOM_PAD
}

fn grid(w: f32) -> (f32, f32) {
    let inner = (w - GRID_INSET * 2.0).max(0.0);
    (GRID_INSET, inner / 3.0)
}

fn favorite_list(store: &Store) -> Vec<&crate::store::Contact> {
    store.contacts.iter().filter(|c| c.favorite).collect()
}

fn sorted_contacts(store: &Store) -> Vec<&crate::store::Contact> {
    let mut v: Vec<&crate::store::Contact> = store.contacts.iter().collect();
    v.sort_by_cached_key(|c| c.name.to_lowercase());
    v
}

fn row_index(y: f32, scroll: f32, n: usize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let rel = y + scroll - CONTENT_Y;
    if rel < 0.0 {
        return None;
    }
    let i = (rel / ROW_H) as usize;
    if i < n { Some(i) } else { None }
}

fn fav_index_at(n: usize, w: f32, scroll: f32, x: f32, y: f32) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let (inset, col_w) = grid(w);
    if col_w <= 0.0 {
        return None;
    }
    let rows = (n + 2) / 3;
    for i in 0..n {
        let (cx, cy) = fav_center(i, inset, col_w, scroll);
        let dx = x - cx;
        let dy = y - cy;
        if dx * dx + dy * dy <= FAV_R * FAV_R {
            return Some(i);
        }
    }
    if x < inset || x >= inset + col_w * 3.0 {
        return None;
    }
    let col = ((x - inset) / col_w) as usize;
    if col >= 3 {
        return None;
    }
    let rel = y + scroll - CONTENT_Y;
    if rel < 0.0 {
        return None;
    }
    let row = (rel / CELL_H) as usize;
    if row >= rows {
        return None;
    }
    let i = row * 3 + col;
    if i < n { Some(i) } else { None }
}

fn fav_center(i: usize, inset: f32, col_w: f32, scroll: f32) -> (f32, f32) {
    let top = CONTENT_Y + (i / 3) as f32 * CELL_H - scroll;
    let cx = inset + col_w * ((i % 3) as f32 + 0.5);
    let cy = top + FAV_TOP + FAV_R;
    (cx, cy)
}

fn draw_person_row(
    g: &mut Gfx<'_, '_>,
    w: f32,
    top: f32,
    name: &str,
    number: &str,
    sub: &str,
    name_color: [u8; 3],
    dur: Option<&str>,
) {
    let cy = top + ROW_H * 0.5;
    g.circle(AV_CX, cy, AV_R, TILE);
    let letter = initial(name, number);
    g.title_center(AV_CX, letter_top(cy, 18.0), &letter, 18.0, TEXT);
    let reserve = dur.map(|d| g.text_width(d, 13.0) + 12.0).unwrap_or(0.0);
    let name_w = (w - TEXT_X - 16.0 - reserve).max(0.0);
    let shown = fit(g, &shown_name(name, number), 16.0, name_w, true);
    g.title(TEXT_X, top + 14.0, &shown, 16.0, name_color);
    let sub_w = (w - TEXT_X - 16.0).max(0.0);
    let sub = fit(g, sub, 13.0, sub_w, false);
    g.text(TEXT_X, top + 38.0, &sub, 13.0, TEXT2);
    if let Some(d) = dur {
        let dw = g.text_width(d, 13.0);
        g.text((w - 16.0 - dw).max(TEXT_X), top + 16.0, d, 13.0, TEXT2);
    }
}

fn recent_color(dir: CallDir) -> [u8; 3] {
    match dir {
        CallDir::Missed => MISSED,
        CallDir::Blocked => TEXT2,
        CallDir::In | CallDir::Out => TEXT,
    }
}

/// Пропущенный и заблокированный без длительности. У состоявшегося — всегда «м:сс», в том числе 0:00.
fn log_duration(dir: CallDir, duration_s: u32) -> Option<String> {
    match dir {
        CallDir::Missed | CallDir::Blocked => None,
        CallDir::In | CallDir::Out => Some(fmt_dur(duration_s)),
    }
}

fn recent_sub(dir: CallDir, ts_ms: i64) -> String {
    let kind = match dir {
        CallDir::Missed => "пропущенный · ",
        CallDir::Blocked => "заблокирован · ",
        CallDir::In => "входящий · ",
        CallDir::Out => "исходящий · ",
    };
    format!("{kind}{}", format_when(ts_ms))
}

/// Последние 9 цифр. Короче — все цифры. Пустая строка ни с чем не совпадает.
fn digit_tail(s: &str) -> String {
    let d: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() > 9 { d[d.len() - 9..].to_string() } else { d }
}

/// В журнале есть запись с тем же хвостом цифр и `CallDir::Blocked`. Файл blocklist не читаем.
pub fn row_blocked(store: &Store, number: &str) -> bool {
    let want = digit_tail(number);
    if want.is_empty() {
        return false;
    }
    store.log.iter().any(|e| e.dir == CallDir::Blocked && digit_tail(&e.number) == want)
}

fn menu_labels(blocked: bool) -> [(&'static str, MenuKind); 2] {
    if blocked {
        [("Снять блок", MenuKind::Unblock), ("Копировать номер", MenuKind::Copy)]
    } else {
        [("Заблокировать", MenuKind::Block), ("Копировать номер", MenuKind::Copy)]
    }
}

fn menu_width(screen_w: f32) -> f32 {
    MENU_W.min(screen_w.max(0.0))
}

/// Меню целиком внутри экрана. Если экран уже самого меню — прижимаем к нулю.
fn place_menu(ax: f32, ay: f32, mw: f32, sw: f32, sh: f32) -> (f32, f32) {
    let mh = MENU_ITEM_H * 2.0;
    let mut x = ax;
    let mut y = ay;
    if sw > 0.0 {
        if x + mw > sw {
            x = sw - mw;
        }
        if x < 0.0 {
            x = 0.0;
        }
    }
    if sh > 0.0 {
        if y + mh > sh {
            y = sh - mh;
        }
        if y < 0.0 {
            y = 0.0;
        }
    }
    (x, y)
}

fn menu_zones(menu: &RowMenu, sw: f32, sh: f32) -> [MenuZone; 2] {
    let mw = menu_width(sw);
    let (x, y) = place_menu(menu.ax, menu.ay, mw, sw, sh);
    let labels = menu_labels(menu.blocked);
    [
        MenuZone { label: labels[0].0, kind: labels[0].1, x, y, w: mw, h: MENU_ITEM_H },
        MenuZone {
            label: labels[1].0,
            kind: labels[1].1,
            x,
            y: y + MENU_ITEM_H,
            w: mw,
            h: MENU_ITEM_H,
        },
    ]
}

fn fmt_dur(sec: u32) -> String {
    format!("{}:{:02}", sec / 60, sec % 60)
}

fn shown_name(name: &str, number: &str) -> String {
    if !name.is_empty() {
        name.to_string()
    } else if number.trim().is_empty() {
        crate::ui_chrome::UNKNOWN.to_string()
    } else {
        format_number(number)
    }
}

fn initial(name: &str, number: &str) -> String {
    let src = if name.is_empty() { number } else { name };
    src.chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

/// Верх строки для `Gfx::title`: у Noto Sans центр заглавной примерно на 0.71 кегля ниже верха.
fn letter_top(cy: f32, size: f32) -> f32 {
    cy - size * 0.71
}

fn measure(g: &mut Gfx<'_, '_>, s: &str, size: f32, medium: bool) -> f32 {
    if medium { g.title_width(s, size) } else { g.text_width(s, size) }
}

fn fit(g: &mut Gfx<'_, '_>, s: &str, size: f32, max_w: f32, medium: bool) -> String {
    if s.is_empty() || max_w <= 0.0 {
        return String::new();
    }
    if measure(g, s, size, medium) <= max_w {
        return s.to_string();
    }
    let mut kept = String::new();
    for ch in s.chars() {
        let mut trial = kept.clone();
        trial.push(ch);
        trial.push('…');
        if measure(g, &trial, size, medium) > max_w {
            break;
        }
        kept.push(ch);
    }
    if kept.is_empty() {
        "…".into()
    } else {
        kept.push('…');
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::{
        grid, hit_nav, log_duration, place_menu, recent_color, recent_sub, row_blocked, shown_name, ListAction, ListsUi,
        NavItem, Tab, CONTENT_Y, FAB_DY, FAV_R, FAV_TOP, MENU_ITEM_H, MENU_W, NAV_H, ROW_H,
    };
    use crate::canvas::Ptr;
    use crate::store::{CallDir, LogEntry, Store};

    fn many_recents() -> Store {
        let mut store = Store::demo();
        for i in 0..20 {
            store.log.push(LogEntry {
                number: "+996555010100".into(),
                name: "Мама".into(),
                dir: CallDir::In,
                ts_ms: 1_760_000_000_000 - (i + 1) * 60_000,
                duration_s: 40,
            });
        }
        store
    }

    #[test]
    fn hit_nav_quarters_and_fab() {
        let w = 393.0;
        let h = 816.0;
        assert_eq!(hit_nav(w, h, w * 0.4, h - 10.0, true), Some(NavItem::Recents));
        assert_eq!(hit_nav(w, h, w * 0.4, h - 10.0, false), Some(NavItem::Recents));
        assert_eq!(hit_nav(w, h, w * 0.1, h - 10.0, true), Some(NavItem::Favorites));
        assert_eq!(hit_nav(w, h, w * 0.6, h - 10.0, false), Some(NavItem::Contacts));

        let fx = w - 40.0;
        let fy = h - NAV_H - FAB_DY;
        assert_eq!(hit_nav(w, h, fx, fy, true), Some(NavItem::Pad));
        assert_ne!(hit_nav(w, h, fx, fy, false), Some(NavItem::Pad));
        assert_eq!(hit_nav(w, h, fx, fy, false), None);

        assert_eq!(hit_nav(w, h, fx, h - NAV_H, true), Some(NavItem::Pad));
        assert_eq!(hit_nav(w, h, fx, h - NAV_H, false), Some(NavItem::Pad));
        assert_eq!(hit_nav(w, h, w * 0.5, h - NAV_H - 30.0, true), None);
    }

    #[test]
    fn new_opens_recents() {
        let ui = ListsUi::new();
        assert_eq!(ui.tab, Tab::Recents);
        assert_eq!(ui.scroll, 0.0);
    }

    #[test]
    fn pointer_nav_without_pixmap() {
        let store = Store::demo();
        let mut ui = ListsUi::new();
        let w = ui.w;
        let h = ui.h;
        assert_eq!(ui.pointer(Ptr::Up, w * 0.4, h - 10.0, &store), ListAction::Nav(NavItem::Recents));
        assert_eq!(
            ui.pointer(Ptr::Up, w - 40.0, h - NAV_H - FAB_DY, &store),
            ListAction::Nav(NavItem::Pad)
        );
        assert_eq!(ui.pointer(Ptr::Down, w * 0.2, h - 8.0, &store), ListAction::None);
        assert_eq!(ui.pointer(Ptr::Up, w * 0.2, h - 8.0, &store), ListAction::Nav(NavItem::Favorites));
    }

    #[test]
    fn pointer_row_calls_until_scrolled() {
        let store = Store::demo();
        let mut ui = ListsUi::new();
        let y0 = CONTENT_Y + ROW_H * 0.5;
        assert_eq!(ui.pointer(Ptr::Up, 80.0, y0, &store), ListAction::Call("+996555010203".into()));

        let y_nur = CONTENT_Y + ROW_H + 20.0;
        ui.pointer(Ptr::Down, 80.0, y_nur + 8.0, &store);
        ui.pointer(Ptr::Move, 80.0, y_nur, &store);
        assert_eq!(ui.pointer(Ptr::Up, 80.0, y_nur, &store), ListAction::Call("+996555010204".into()));

        ui.pointer(Ptr::Down, 80.0, y_nur, &store);
        ui.pointer(Ptr::Move, 80.0, y_nur - 9.0, &store);
        assert_eq!(ui.pointer(Ptr::Up, 80.0, y_nur - 9.0, &store), ListAction::None);

        assert_eq!(ui.pointer(Ptr::Up, 80.0, 40.0, &store), ListAction::None);
        let below = CONTENT_Y + ROW_H * store.log.len() as f32 + 8.0;
        assert_eq!(ui.pointer(Ptr::Up, 80.0, below, &store), ListAction::None);
    }

    #[test]
    fn pointer_scrolls_and_wheel_clamps() {
        let store = many_recents();
        let mut ui = ListsUi::new();
        ui.pointer(Ptr::Down, 80.0, 300.0, &store);
        ui.pointer(Ptr::Move, 80.0, 260.0, &store);
        assert!((ui.scroll - 40.0).abs() < 0.01, "scroll {}", ui.scroll);
        assert_eq!(ui.pointer(Ptr::Up, 80.0, 260.0, &store), ListAction::None);
        assert!((ui.scroll - 40.0).abs() < 0.01);

        ui.on_scroll(-10.0);
        assert!((ui.scroll - 30.0).abs() < 0.01);
        ui.on_scroll(-10_000.0);
        assert_eq!(ui.scroll, 0.0);
        ui.on_scroll(10_000.0);
        assert!((ui.scroll - ui.max_scroll).abs() < 0.01);
        assert!(ui.max_scroll > 40.0);
    }

    #[test]
    fn favorites_cell_and_sorted_contacts() {
        let store = Store::demo();
        let mut ui = ListsUi::new();
        ui.tab = Tab::Favorites;
        let (inset, col_w) = grid(ui.w);
        let cx = inset + col_w * 0.5;
        let cy = CONTENT_Y + FAV_TOP + FAV_R;
        assert_eq!(ui.pointer(Ptr::Up, cx, cy, &store), ListAction::Call("+996555010203".into()));

        ui.tab = Tab::Favorites;
        let x3 = inset + col_w * 2.5;
        assert_eq!(ui.pointer(Ptr::Up, x3, cy, &store), ListAction::Call("+996555010100".into()));

        ui.tab = Tab::Contacts;
        let y_mama = CONTENT_Y + ROW_H + 10.0;
        assert_eq!(ui.pointer(Ptr::Up, 90.0, CONTENT_Y + 10.0, &store), ListAction::Call("+996555010203".into()));
        assert_eq!(ui.pointer(Ptr::Up, 90.0, y_mama, &store), ListAction::Call("+996555010100".into()));
        let y_help = CONTENT_Y + ROW_H * 3.0 + 10.0;
        assert_eq!(ui.pointer(Ptr::Up, 90.0, y_help, &store), ListAction::Call("+996555019900".into()));
    }

    #[test]
    fn missed_has_no_duration_completed_does() {
        assert_eq!(log_duration(CallDir::Missed, 12), None);
        assert_eq!(log_duration(CallDir::Missed, 0), None);
        assert_eq!(log_duration(CallDir::Blocked, 12), None);
        assert_eq!(log_duration(CallDir::Blocked, 0), None);
        assert_eq!(log_duration(CallDir::Out, 84), Some("1:24".into()));
        assert_eq!(log_duration(CallDir::In, 40), Some("0:40".into()));
        assert_eq!(log_duration(CallDir::In, 0), Some("0:00".into()));
        assert!(recent_sub(CallDir::Blocked, 1_760_000_000_000).starts_with("заблокирован · "));
        assert_eq!(recent_color(CallDir::Blocked), crate::theme::TEXT2);
        assert_eq!(recent_color(CallDir::Missed), crate::theme::MISSED);
        assert_eq!(recent_color(CallDir::Out), crate::theme::TEXT);
    }

    #[test]
    fn tab_change_resets_scroll() {
        let store = many_recents();
        let mut ui = ListsUi::new();
        ui.pointer(Ptr::Down, 40.0, 200.0, &store);
        ui.on_scroll(25.0);
        assert!(ui.scroll > 0.0);
        ui.tab = Tab::Contacts;
        ui.on_scroll(5.0);
        assert!((ui.scroll - 5.0).abs() < 0.01);
    }

    fn aigerim_y(ui: &ListsUi) -> f32 {
        assert_eq!(ui.tab, Tab::Recents);
        CONTENT_Y + ROW_H * 0.5
    }

    #[test]
    fn hold_and_secondary_block_menu_on_aigerim() {
        let store = Store::demo();
        let mut ui = ListsUi::new();
        let y0 = aigerim_y(&ui);
        assert!(!row_blocked(&store, "+996555010203"));

        assert_eq!(ui.hold(80.0, y0, &store), ListAction::None);
        let zones = ui.menu_zones();
        assert_eq!(zones.len(), 2);
        assert_eq!(zones[0].label, "Заблокировать");
        assert_eq!(zones[1].label, "Копировать номер");
        for z in &zones {
            assert!(z.h >= 48.0, "высота пункта {}", z.h);
            assert!((z.h - MENU_ITEM_H).abs() < 0.01);
        }
        // Отпускание удержания меню не закрывает и номер не блокирует.
        assert_eq!(ui.pointer(Ptr::Up, 80.0, y0, &store), ListAction::None);
        assert_eq!(ui.menu_zones().len(), 2);

        let z = ui.menu_zones()[0];
        let (cx, cy) = (z.x + z.w * 0.5, z.y + z.h * 0.5);
        assert_eq!(ui.pointer(Ptr::Down, cx, cy, &store), ListAction::None);
        assert_eq!(ui.pointer(Ptr::Up, cx, cy, &store), ListAction::Block("+996555010203".into()));
        assert!(ui.menu_zones().is_empty());

        assert_eq!(ui.secondary(80.0, y0, &store), ListAction::None);
        let zones = ui.menu_zones();
        assert_eq!(zones[0].label, "Заблокировать");
        assert!(zones.iter().all(|z| z.h >= 48.0 && z.x >= 0.0 && z.y >= 0.0));
        assert!(zones.iter().all(|z| z.x + z.w <= ui.w + 0.05 && z.y + z.h <= ui.h + 0.05));
        let copy = zones[1];
        assert_eq!(
            ui.pointer(Ptr::Up, copy.x + 8.0, copy.y + copy.h - 1.0, &store),
            ListAction::Copy("+996555010203".into())
        );
        assert!(ui.menu_zones().is_empty());

        ui.secondary(ui.w - 1.0, y0, &store);
        for z in ui.menu_zones() {
            assert!(z.h >= 48.0);
            assert!(z.x >= -0.01 && z.y >= -0.01);
            assert!(z.x + z.w <= ui.w + 0.05, "меню x {} вылезло за {}", z.x + z.w, ui.w);
            assert!(z.y + z.h <= ui.h + 0.05);
        }
        assert_eq!(ui.pointer(Ptr::Up, 4.0, 4.0, &store), ListAction::None);
        assert!(ui.menu_zones().is_empty());

        let (x, y) = place_menu(400.0, 820.0, MENU_W, 392.0, 851.0);
        assert!(x >= 0.0 && y >= 0.0);
        assert!(x + MENU_W <= 392.0 + 0.01);
        assert!(y + MENU_ITEM_H * 2.0 <= 851.0 + 0.01);
    }

    #[test]
    fn blocked_tail_offers_unblock() {
        let mut store = Store::demo();
        store.log.insert(
            0,
            LogEntry {
                number: "0555010203".into(),
                name: "Айгерим".into(),
                dir: CallDir::Blocked,
                ts_ms: 1_760_000_000_000,
                duration_s: 9,
            },
        );
        assert!(row_blocked(&store, "+996 555 010 203"));
        assert!(row_blocked(&store, "+996555010203"));
        assert!(!row_blocked(&store, "+996555010204"));
        assert!(!row_blocked(&store, ""));

        let mut ui = ListsUi::new();
        let y0 = CONTENT_Y + ROW_H * 0.5;
        assert_eq!(ui.secondary(90.0, y0, &store), ListAction::None);
        let z = ui.menu_zones()[0];
        assert_eq!(z.label, "Снять блок");
        assert!(z.h >= 48.0);
        assert_eq!(
            ui.pointer(Ptr::Up, z.x + z.w * 0.5, z.y + 10.0, &store),
            ListAction::Unblock("0555010203".into())
        );

        let y_old = CONTENT_Y + ROW_H * 1.5;
        ui.hold(80.0, y_old, &store);
        assert_eq!(ui.menu_zones()[0].label, "Снять блок");
        ui.pointer(Ptr::Up, 80.0, y_old, &store);
        let z = ui.menu_zones()[0];
        assert_eq!(
            ui.pointer(Ptr::Up, z.x + 20.0, z.y + z.h * 0.5, &store),
            ListAction::Unblock("+996555010203".into())
        );
    }

    #[test]
    fn hidden_number_row_has_label() {
        assert_eq!(shown_name("", ""), "Неизвестный номер");
        assert_eq!(shown_name("", "  "), "Неизвестный номер");
        assert_eq!(shown_name("Мама", ""), "Мама");
        assert_eq!(shown_name("", "0555010203"), "+996 555 010 203");
    }
}
