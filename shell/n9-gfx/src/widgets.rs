//! Виджеты Material 3. Правила:
//! * `draw(c, ctx, rect)` рисует и запоминает rect — по нему же `event` делает проверку попадания;
//! * элемент, не попавший в кадр (за клипом ScrollView), не рисуйте (rect остаётся нулевым/старым — см. `Canvas::visible`
//!   и `hide()`), иначе он продолжит ловить касания;
//! * `event(&Event, ctx)` сам зовёт ctx.redraw()/ctx.animate(), возвращает результат действия.

use crate::app::Ctx;
use crate::canvas::{Canvas, TextStyle};
use crate::event::{keys, Event};
use crate::geom::{Color, Rect};
use crate::gesture::Scroll;
use crate::text::Align;
use crate::theme::*;

// ---------- анимация ----------
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Плавное движение значения к цели (ease-out cubic).
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    from: f32,
    to: f32,
    start: u64,
    dur: u64,
}

impl Anim {
    pub fn new(v: f32) -> Anim {
        Anim { from: v, to: v, start: 0, dur: ANIM_MS }
    }
    pub fn set(&mut self, target: f32, now: u64) {
        if (target - self.to).abs() > f32::EPSILON {
            self.from = self.value(now);
            self.to = target;
            self.start = now;
        }
    }
    pub fn jump(&mut self, v: f32) {
        self.from = v;
        self.to = v;
    }
    pub fn value(&self, now: u64) -> f32 {
        if self.dur == 0 || now >= self.start + self.dur {
            return self.to;
        }
        let t = (now.saturating_sub(self.start)) as f32 / self.dur as f32;
        self.from + (self.to - self.from) * ease_out(t)
    }
    pub fn active(&self, now: u64) -> bool {
        now < self.start + self.dur && (self.from - self.to).abs() > f32::EPSILON
    }
    pub fn target(&self) -> f32 {
        self.to
    }
}

// ---------- нажатие ----------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Tap,
    Long,
}

/// Состояние нажатия + запомненный rect.
#[derive(Clone, Copy, Debug, Default)]
pub struct Press {
    pub rect: Rect,
    pub down: bool,
}

impl Press {
    pub fn hide(&mut self) {
        self.rect = Rect::ZERO;
        self.down = false;
    }
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<Act> {
        match *e {
            Event::Down { x, y } => {
                if self.rect.contains(x, y) {
                    self.down = true;
                    ctx.redraw();
                }
            }
            Event::DragStart { .. } | Event::Cancel | Event::Up { .. } => {
                if self.down {
                    self.down = false;
                    ctx.redraw();
                }
            }
            Event::Tap { x, y } if self.rect.contains(x, y) => return Some(Act::Tap),
            Event::LongPress { x, y } if self.rect.contains(x, y) => {
                if self.down {
                    self.down = false;
                    ctx.redraw();
                }
                return Some(Act::Long);
            }
            _ => {}
        }
        None
    }
    /// Подсветка нажатия поверх фигуры.
    pub fn overlay(&self, c: &mut Canvas, r: Rect, radius: f32, fg: Color) {
        if self.down {
            c.rrect(r, radius, fg.alpha(0.12));
        }
    }
}

// ---------- кнопка ----------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    Filled,
    Tonal,
    Outlined,
    Text,
}

pub struct Button {
    pub label: String,
    pub icon: Option<char>,
    pub kind: ButtonKind,
    pub enabled: bool,
    pub press: Press,
}

impl Button {
    pub fn new(label: &str, kind: ButtonKind) -> Button {
        Button { label: label.into(), icon: None, kind, enabled: true, press: Press::default() }
    }
    pub fn with_icon(mut self, icon: char) -> Button {
        self.icon = Some(icon);
        self
    }
    /// Естественная ширина кнопки.
    pub fn width(&self, c: &mut Canvas) -> f32 {
        let st = TextStyle::medium(FS_BODY, TEXT);
        let pad = if self.icon.is_some() { 16.0 + 8.0 + 24.0 } else { 24.0 * 2.0 };
        let pad = if self.kind == ButtonKind::Text && self.icon.is_none() { 12.0 * 2.0 } else { pad };
        c.measure(&self.label, &st) + pad + if self.icon.is_some() { 18.0 } else { 0.0 }
    }
    pub fn draw(&mut self, c: &mut Canvas, _ctx: &mut Ctx, r: Rect) {
        if !c.visible(r) {
            return self.press.hide();
        }
        self.press.rect = r;
        let (bg, fg) = match self.kind {
            ButtonKind::Filled => (Some(PRIMARY), ON_PRIMARY),
            ButtonKind::Tonal => (Some(SECONDARY_CONTAINER), ON_SECONDARY_CONTAINER),
            ButtonKind::Outlined | ButtonKind::Text => (None, PRIMARY),
        };
        let k = if self.enabled { 1.0 } else { 0.38 };
        if let Some(bg) = bg {
            let bg = if self.enabled { bg } else { TEXT.alpha(0.12) };
            c.rrect(r, R_FULL, bg);
        } else if self.kind == ButtonKind::Outlined {
            c.stroke_rrect(r, R_FULL, 1.0, OUTLINE.alpha(k));
        }
        if self.enabled {
            self.press.overlay(c, r, R_FULL, fg);
        }
        let fg = if self.enabled { fg } else { TEXT.alpha(0.38) };
        let st = TextStyle::medium(FS_BODY, fg);
        let tw = c.measure(&self.label, &st);
        let iw = if self.icon.is_some() { 18.0 + 8.0 } else { 0.0 };
        let mut x = r.cx() - (tw + iw) / 2.0;
        if let Some(ic) = self.icon {
            c.icon(ic, x + 9.0, r.cy(), 18.0, fg);
            x += iw;
        }
        c.text(x, r.cy() - st.line_h() / 2.0, &self.label, &st);
    }
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> bool {
        self.enabled && self.press.event(e, ctx) == Some(Act::Tap)
    }
}

// ---------- кнопка-значок ----------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    Standard,
    Filled,
    Tonal,
}

pub struct IconButton {
    pub icon: char,
    pub kind: IconKind,
    pub selected: bool,
    pub press: Press,
}

impl IconButton {
    pub fn new(icon: char, kind: IconKind) -> IconButton {
        IconButton { icon, kind, selected: false, press: Press::default() }
    }
    /// r — зона касания (обычно 48×48), круг рисуется на 8 dp меньше.
    pub fn draw(&mut self, c: &mut Canvas, _ctx: &mut Ctx, r: Rect) {
        if !c.visible(r) {
            return self.press.hide();
        }
        self.press.rect = r;
        let d = r.w.min(r.h) - 8.0;
        let (cx, cy) = (r.cx(), r.cy());
        let (bg, fg) = match (self.kind, self.selected) {
            (IconKind::Filled, _) | (IconKind::Standard, true) => (Some(PRIMARY), ON_PRIMARY),
            (IconKind::Tonal, _) => (Some(SECONDARY_CONTAINER), ON_SECONDARY_CONTAINER),
            (IconKind::Standard, false) => (None, TEXT2),
        };
        if let Some(bg) = bg {
            c.circle(cx, cy, d / 2.0, bg);
        }
        if self.press.down {
            c.circle(cx, cy, d / 2.0, fg.alpha(0.12));
        }
        c.icon(self.icon, cx, cy, 24.0, fg);
    }
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> bool {
        self.press.event(e, ctx) == Some(Act::Tap)
    }
}

// ---------- строка списка ----------
pub struct ListItem {
    pub icon: Option<char>,
    pub app_icon: Option<String>,
    pub title: String,
    pub subtitle: Option<String>,
    pub trailing: Option<String>,
    pub divider: bool,
    pub press: Press,
}

impl ListItem {
    pub fn new(title: &str) -> ListItem {
        ListItem { icon: None, app_icon: None, title: title.into(), subtitle: None, trailing: None, divider: false, press: Press::default() }
    }
    pub fn icon(mut self, i: char) -> ListItem {
        self.icon = Some(i);
        self
    }
    pub fn app_icon(mut self, n: &str) -> ListItem {
        self.app_icon = Some(n.into());
        self
    }
    pub fn subtitle(mut self, s: &str) -> ListItem {
        self.subtitle = Some(s.into());
        self
    }
    pub fn trailing(mut self, s: &str) -> ListItem {
        self.trailing = Some(s.into());
        self
    }
    pub fn height(&self) -> f32 {
        if self.subtitle.is_some() {
            LIST_H2
        } else {
            LIST_H1
        }
    }
    /// Рисует строку; возвращает прямоугольник справа (52×h) под свой виджет, например Switch.
    pub fn draw(&mut self, c: &mut Canvas, _ctx: &mut Ctx, r: Rect) -> Rect {
        let slot = Rect::new(r.right() - 16.0 - 52.0, r.y, 52.0, r.h);
        if !c.visible(r) {
            self.press.hide();
            return slot;
        }
        self.press.rect = r;
        self.press.overlay(c, r, 0.0, TEXT);
        let mut x = r.x + 16.0;
        if let Some(n) = &self.app_icon {
            c.app_icon(n, x, r.cy() - 20.0, 40.0);
            x += 40.0 + 16.0;
        } else if let Some(i) = self.icon {
            c.circle(x + 20.0, r.cy(), 20.0, SECONDARY_CONTAINER);
            c.icon(i, x + 20.0, r.cy(), 24.0, ON_SECONDARY_CONTAINER);
            x += 40.0 + 16.0;
        }
        let mut right = r.right() - 16.0;
        if let Some(t) = &self.trailing {
            let st = TextStyle::regular(FS_BODY, TEXT2);
            let w = c.measure(t, &st);
            c.text(right - w, r.cy() - st.line_h() / 2.0, t, &st);
            right -= w + 12.0;
        }
        let tw = (right - x).max(0.0);
        let ts = TextStyle::regular(FS_BODY_L, TEXT);
        if let Some(sub) = &self.subtitle {
            let ss = TextStyle::regular(FS_BODY, TEXT2);
            let (a, b) = (ts.line_h(), ss.line_h());
            let y0 = r.cy() - (a + b) / 2.0;
            c.text_in(Rect::new(x, y0, tw, a), &self.title, &ts, Align::Left);
            c.text_in(Rect::new(x, y0 + a, tw, b), sub, &ss, Align::Left);
        } else {
            c.text_in(Rect::new(x, r.y, tw, r.h), &self.title, &ts, Align::Left);
        }
        if self.divider {
            c.rect(Rect::new(x, r.bottom() - 0.5, r.right() - x, 0.5), OUTLINE_VARIANT);
        }
        slot
    }
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<Act> {
        self.press.event(e, ctx)
    }
}

// ---------- переключатель ----------
pub struct Switch {
    pub on: bool,
    anim: Anim,
    pub press: Press,
}

impl Switch {
    pub const W: f32 = 52.0;
    pub const H: f32 = 32.0;
    pub fn new(on: bool) -> Switch {
        Switch { on, anim: Anim::new(on as i32 as f32), press: Press::default() }
    }
    pub fn set(&mut self, on: bool, ctx: &mut Ctx) {
        if self.on != on {
            self.on = on;
            self.anim.set(on as i32 as f32, ctx.now);
            ctx.animate();
        }
    }
    /// r — любая область; переключатель 52×32 по центру. Зона касания — вся r (расширена до 48 по высоте).
    pub fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx, r: Rect) {
        if !c.visible(r) {
            return self.press.hide();
        }
        let t = self.anim.value(ctx.now);
        if self.anim.active(ctx.now) {
            ctx.animate();
        }
        let tr = Rect::new(r.cx() - Self::W / 2.0, r.cy() - Self::H / 2.0, Self::W, Self::H);
        self.press.rect = Rect::new(tr.x - 4.0, r.cy() - 24.0, Self::W + 8.0, 48.0);
        let track = SURFACE_HIGHEST.mix(PRIMARY, t);
        c.rrect(tr, R_FULL, track);
        if t < 1.0 {
            c.stroke_rrect(tr, R_FULL, 2.0, OUTLINE.alpha(1.0 - t));
        }
        let d = (16.0 + 8.0 * t) + if self.press.down { 4.0 } else { 0.0 };
        let x0 = tr.x + 16.0;
        let x1 = tr.right() - 16.0;
        let cx = x0 + (x1 - x0) * t;
        let thumb = OUTLINE.mix(ON_PRIMARY, t);
        if self.press.down {
            c.circle(cx, tr.cy(), 20.0, thumb.alpha(0.12));
        }
        c.circle(cx, tr.cy(), d / 2.0, thumb);
        if t > 0.3 {
            // галочка внутри включённого
            let a = ((t - 0.3) / 0.7).clamp(0.0, 1.0);
            c.icon(crate::icons::names::CHECK, cx, tr.cy(), 16.0, PRIMARY.alpha(a));
        }
    }
    /// Some(новое значение) при переключении тапом.
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<bool> {
        if self.press.event(e, ctx) == Some(Act::Tap) {
            let v = !self.on;
            self.set(v, ctx);
            return Some(v);
        }
        None
    }
}

// ---------- ползунок ----------
pub struct Slider {
    pub value: f32,
    pub icon: Option<char>,
    pub dragging: bool,
    pub rect: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderEv {
    pub value: f32,
    /// Палец отпущен — значение окончательное.
    pub released: bool,
}

impl Slider {
    pub fn new(value: f32) -> Slider {
        Slider { value, icon: None, dragging: false, rect: Rect::ZERO }
    }
    pub fn with_icon(mut self, i: char) -> Slider {
        self.icon = Some(i);
        self
    }
    pub fn draw(&mut self, c: &mut Canvas, _ctx: &mut Ctx, r: Rect) {
        if !c.visible(r) {
            self.rect = Rect::ZERO;
            return;
        }
        self.rect = r;
        c.rrect(r, R_FULL, SURFACE_HIGHEST);
        c.push_clip(r);
        let fw = (r.w * self.value.clamp(0.0, 1.0)).max(0.0);
        if fw > 0.0 {
            c.rrect(Rect::new(r.x, r.y, fw.max(r.h.min(fw + 0.0)), r.h), R_FULL, PRIMARY);
            // ручка-черта на границе
            if fw > r.h * 0.6 && fw < r.w - 2.0 {
                c.rrect(Rect::new(r.x + fw - 7.0, r.cy() - 8.0, 3.0, 16.0), 1.5, ON_PRIMARY.alpha(0.5));
            }
        }
        c.pop_clip();
        if let Some(i) = self.icon {
            let cx = r.x + r.h / 2.0;
            let col = if fw > r.h * 0.5 { ON_PRIMARY } else { TEXT2 };
            c.icon(i, cx, r.cy(), 24.0, col);
        }
    }
    fn val_at(&self, x: f32) -> f32 {
        ((x - self.rect.x) / self.rect.w.max(1.0)).clamp(0.0, 1.0)
    }
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<SliderEv> {
        match *e {
            Event::Down { x, y } if self.rect.contains(x, y) => {
                self.dragging = true;
                self.value = self.val_at(x);
                ctx.redraw();
                Some(SliderEv { value: self.value, released: false })
            }
            Event::Move { x, .. } if self.dragging => {
                self.value = self.val_at(x);
                ctx.redraw();
                Some(SliderEv { value: self.value, released: false })
            }
            Event::Up { x, .. } if self.dragging => {
                self.dragging = false;
                self.value = self.val_at(x);
                ctx.redraw();
                Some(SliderEv { value: self.value, released: true })
            }
            Event::Cancel if self.dragging => {
                self.dragging = false;
                ctx.redraw();
                Some(SliderEv { value: self.value, released: true })
            }
            _ => None,
        }
    }
}

// ---------- верхняя панель ----------
pub struct TopBar {
    pub title: String,
    pub back: bool,
    pub actions: Vec<IconButton>,
    back_btn: IconButton,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopBarEv {
    Back,
    Action(usize),
}

impl TopBar {
    pub fn new(title: &str, back: bool) -> TopBar {
        TopBar { title: title.into(), back, actions: Vec::new(), back_btn: IconButton::new(crate::icons::names::ARROW_BACK, IconKind::Standard) }
    }
    pub fn action(mut self, icon: char) -> TopBar {
        self.actions.push(IconButton::new(icon, IconKind::Standard));
        self
    }
    pub fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx, r: Rect) {
        let mut x = r.x + 4.0;
        if self.back {
            self.back_btn.draw(c, ctx, Rect::new(x, r.cy() - 24.0, 48.0, 48.0));
            x += 48.0 + 4.0;
        } else {
            x += 12.0;
        }
        let mut right = r.right() - 4.0;
        for a in self.actions.iter_mut().rev() {
            a.draw(c, ctx, Rect::new(right - 48.0, r.cy() - 24.0, 48.0, 48.0));
            right -= 48.0;
        }
        c.text_in(Rect::new(x, r.y, (right - x - 8.0).max(0.0), r.h), &self.title, &TextStyle::regular(FS_TITLE, TEXT), Align::Left);
    }
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<TopBarEv> {
        if self.back && self.back_btn.event(e, ctx) {
            return Some(TopBarEv::Back);
        }
        for (i, a) in self.actions.iter_mut().enumerate() {
            if a.event(e, ctx) {
                return Some(TopBarEv::Action(i));
            }
        }
        None
    }
}

// ---------- нижняя навигация ----------
pub struct Tabs {
    pub items: Vec<(char, String)>,
    pub selected: usize,
    prev: usize,
    anim: Anim,
    rect: Rect,
    down: Option<usize>,
}

impl Tabs {
    pub fn new(items: &[(char, &str)], selected: usize) -> Tabs {
        Tabs { items: items.iter().map(|(i, s)| (*i, s.to_string())).collect(), selected, prev: selected, anim: Anim::new(1.0), rect: Rect::ZERO, down: None }
    }
    pub fn select(&mut self, i: usize, ctx: &mut Ctx) {
        if i != self.selected && i < self.items.len() {
            self.prev = self.selected;
            self.selected = i;
            self.anim.jump(0.0);
            self.anim.set(1.0, ctx.now);
            ctx.animate();
        }
    }
    /// r — полоса высотой TABS_H (80).
    pub fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx, r: Rect) {
        self.rect = r;
        c.rect(r, SURFACE_CONTAINER);
        let t = self.anim.value(ctx.now);
        if self.anim.active(ctx.now) {
            ctx.animate();
        }
        let n = self.items.len().max(1);
        let w = r.w / n as f32;
        for (i, (ic, label)) in self.items.iter().enumerate() {
            let cell = Rect::new(r.x + w * i as f32, r.y, w, r.h);
            let sel = i == self.selected;
            let pill_w = 64.0;
            let pill = Rect::new(cell.cx() - pill_w / 2.0, r.y + 12.0, pill_w, 32.0);
            let k = if sel {
                t
            } else if i == self.prev {
                1.0 - t
            } else {
                0.0
            };
            if k > 0.0 {
                let pw = pill_w * (0.4 + 0.6 * k);
                c.rrect(Rect::new(cell.cx() - pw / 2.0, pill.y, pw, 32.0), R_FULL, SECONDARY_CONTAINER.alpha(k));
            }
            if self.down == Some(i) {
                c.rrect(pill, R_FULL, TEXT.alpha(0.12));
            }
            let fg = if sel { ON_SECONDARY_CONTAINER } else { TEXT2 };
            c.icon(*ic, cell.cx(), pill.cy(), 24.0, fg);
            let st = if sel { TextStyle::medium(FS_CAPTION, TEXT) } else { TextStyle::medium(FS_CAPTION, TEXT2) };
            c.text_in(Rect::new(cell.x, pill.bottom() + 4.0, cell.w, 16.0), label, &st, Align::Center);
        }
    }
    fn cell_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.rect.contains(x, y) {
            return None;
        }
        let w = self.rect.w / self.items.len().max(1) as f32;
        Some((((x - self.rect.x) / w) as usize).min(self.items.len().saturating_sub(1)))
    }
    /// Some(i) — выбрана вкладка i (в том числе повторно уже выбранная).
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<usize> {
        match *e {
            Event::Down { x, y } => {
                self.down = self.cell_at(x, y);
                if self.down.is_some() {
                    ctx.redraw();
                }
            }
            Event::Up { .. } | Event::Cancel | Event::DragStart { .. } => {
                if self.down.take().is_some() {
                    ctx.redraw();
                }
            }
            Event::Tap { x, y } => {
                if let Some(i) = self.cell_at(x, y) {
                    self.select(i, ctx);
                    return Some(i);
                }
            }
            _ => {}
        }
        None
    }
}

// ---------- прокрутка ----------
/// Прокручиваемая область. Физика — [`Scroll`] (1:1, резинка, флинг, пружина к краю).
/// Дети рисуются в координатах, которые вернул [`ScrollView::begin`]; за клипом их не рисуйте.
pub struct ScrollView {
    pub offset: f32,
    pub view: Rect,
    content_h: f32,
    phys: Scroll,
    armed: bool,
    pub dragging: bool,
}

/// То же, что [`ScrollView`].
pub type Scrolled = ScrollView;

impl Default for ScrollView {
    fn default() -> Self {
        ScrollView {
            offset: 0.0,
            view: Rect::ZERO,
            content_h: 0.0,
            phys: Scroll::new(0.0),
            armed: false,
            dragging: false,
        }
    }
}

impl ScrollView {
    pub fn new() -> ScrollView {
        Self::default()
    }
    pub fn max_offset(&self) -> f32 {
        let h = if self.view.h.is_finite() { self.view.h } else { 0.0 };
        let ch = if self.content_h.is_finite() { self.content_h } else { 0.0 };
        (ch - h).max(0.0)
    }
    pub fn scroll_to(&mut self, y: f32) {
        self.tune();
        self.phys.jump(y);
        self.offset = self.phys.offset;
        self.dragging = false;
    }
    pub fn is_moving(&self) -> bool {
        self.dragging || self.phys.moving()
    }
    /// Инерция или пружина после отпускания: из `draw` снова нужен `ctx.animate()`.
    pub fn needs_frame(&self) -> bool {
        !self.dragging && self.phys.moving()
    }
    fn tune(&mut self) {
        self.phys.min = 0.0;
        self.phys.max = self.max_offset();
    }
    /// Подхватить внешний `offset`, но не обрывать резинку и инерцию жёстким clamp.
    fn adopt(&mut self) {
        self.tune();
        let idle = !self.dragging && !self.phys.finger_down() && !self.phys.moving();
        if idle {
            let want = if (self.offset - self.phys.offset).abs() > 0.01 { self.offset } else { self.phys.offset };
            let out = want < self.phys.min || want > self.phys.max;
            if (want - self.phys.offset).abs() > 0.01 || out {
                self.phys.jump(want);
            }
        }
        self.offset = self.phys.offset;
    }
    /// Начало области прокрутки: клип + Y начала содержимого в экранных координатах.
    /// Пока палец, флинг или пружина — offset не зажимается (резинка видна).
    pub fn begin(&mut self, c: &mut Canvas, view: Rect, content_h: f32) -> f32 {
        self.view = view;
        self.content_h = if content_h.is_finite() { content_h.max(0.0) } else { 0.0 };
        self.adopt();
        c.push_clip(view);
        view.y - self.offset
    }
    pub fn end(&mut self, c: &mut Canvas) {
        c.pop_clip();
        if self.max_offset() > 0.0 && self.is_moving() && self.content_h > 1.0 {
            let v = self.view;
            let cap = if v.h.is_finite() { v.h.max(0.0) } else { 0.0 };
            // clamp паникует, если min > max (окно ниже 24 dp).
            let raw = v.h * v.h / self.content_h;
            let th = if cap <= 24.0 { cap } else { raw.clamp(24.0, cap) };
            let t = (self.offset / self.max_offset()).clamp(0.0, 1.0);
            let ty = v.y + (v.h - th) * t;
            c.rrect(Rect::new(v.right() - 5.0, ty, 3.0, th), 1.5, TEXT2.alpha(0.5));
        }
    }
    /// Как [`ScrollView::end`], плюс просьба кадра, если физика ещё жива.
    /// Цикл Wayland обнуляет `ctx.anim` в `draw` до `App::draw`, поэтому одного
    /// `animate` из `event(Tick)` мало: из draw зовите `finish`, не голый `end`.
    pub fn finish(&mut self, c: &mut Canvas, ctx: &mut Ctx) {
        self.end(c);
        if self.needs_frame() {
            ctx.animate();
        }
    }
    /// true — событие использовано прокруткой (содержимое сдвинулось или идёт физика).
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> bool {
        match *e {
            Event::Down { x, y } => {
                self.tune();
                self.armed = self.view.contains(x, y);
                if self.armed {
                    self.phys.grab();
                    self.offset = self.phys.offset;
                }
            }
            Event::DragStart { .. } if self.armed => {
                self.dragging = true;
                ctx.redraw();
            }
            Event::Drag { dy, .. } if self.dragging => {
                self.tune();
                self.phys.drag(dy);
                self.offset = self.phys.offset;
                ctx.redraw();
                return true;
            }
            Event::Up { .. } => {
                let was = self.armed;
                self.armed = false;
                if was && !self.dragging {
                    self.phys.end_drag(0.0);
                    self.offset = self.phys.offset;
                    if self.phys.moving() {
                        ctx.animate();
                    }
                }
            }
            Event::DragEnd { vy, .. } if self.dragging => {
                self.dragging = false;
                self.armed = false;
                self.tune();
                // vy — скорость пальца (вниз > 0), как у шторки; Scroll переворачивает сам.
                self.phys.end_drag(vy);
                self.offset = self.phys.offset;
                if self.phys.moving() {
                    ctx.animate();
                } else {
                    ctx.redraw();
                }
            }
            Event::Cancel => {
                let touched = self.dragging || self.armed || self.phys.finger_down();
                self.armed = false;
                if touched {
                    self.dragging = false;
                    self.phys.end_drag(0.0);
                    self.offset = self.phys.offset;
                    if self.phys.moving() {
                        ctx.animate();
                    } else {
                        ctx.redraw();
                    }
                }
            }
            Event::Wheel { x, y, dy, .. } if self.view.contains(x, y) => {
                self.tune();
                let next = (self.phys.offset + dy).clamp(0.0, self.phys.max);
                self.phys.jump(next);
                self.offset = self.phys.offset;
                self.dragging = false;
                ctx.redraw();
                return true;
            }
            Event::Tick { dt } if !self.dragging && self.phys.moving() => {
                self.tune();
                // dt=0 не сдвинет физику и зациклит кадры — хотя бы 1 мс.
                let live = self.phys.step(dt.max(1));
                self.offset = self.phys.offset;
                if live {
                    ctx.animate();
                } else {
                    ctx.redraw();
                }
                return true;
            }
            _ => {}
        }
        false
    }
}

// ---------- поле ввода ----------
pub struct TextField {
    pub text: String,
    pub placeholder: String,
    pub password: bool,
    pub focused: bool,
    preedit: String,
    rect: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldEv {
    Changed,
    Submit,
}

impl TextField {
    pub fn new(placeholder: &str) -> TextField {
        TextField { text: String::new(), placeholder: placeholder.into(), password: false, focused: false, preedit: String::new(), rect: Rect::ZERO }
    }
    pub fn focus(&mut self, ctx: &mut Ctx) {
        if !self.focused {
            self.focused = true;
            ctx.text_input(true);
            ctx.redraw();
        }
    }
    pub fn blur(&mut self, ctx: &mut Ctx) {
        if self.focused {
            self.focused = false;
            self.preedit.clear();
            ctx.text_input(false);
            ctx.redraw();
        }
    }
    pub fn set_text(&mut self, s: &str) {
        self.text = s.to_string();
    }
    pub fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx, r: Rect) {
        if !c.visible(r) {
            self.rect = Rect::ZERO;
            return;
        }
        self.rect = r;
        c.rrect(r, R_L, SURFACE_HIGHEST);
        if self.focused {
            c.stroke_rrect(r, R_L, 2.0, PRIMARY);
        }
        let inner = Rect::new(r.x + 16.0, r.y, r.w - 32.0, r.h);
        let st = TextStyle::regular(FS_BODY_L, TEXT);
        let shown: String = if self.password { "\u{2022}".repeat(self.text.chars().count()) } else { self.text.clone() };
        if shown.is_empty() && self.preedit.is_empty() {
            c.text_in(inner, &self.placeholder, &TextStyle::regular(FS_BODY_L, TEXT2), Align::Left);
            if self.focused {
                c.rect(Rect::new(inner.x, r.cy() - 11.0, 2.0, 22.0), PRIMARY);
                ctx.set_cursor_rect(inner.x, r.y, 2.0, r.h);
            }
            return;
        }
        let full = format!("{shown}{}", self.preedit);
        let w = c.measure(&full, &st);
        c.push_clip(inner);
        let x = if w > inner.w - 4.0 { inner.right() - w - 2.0 } else { inner.x };
        c.text(x, r.cy() - st.line_h() / 2.0, &full, &st);
        if !self.preedit.is_empty() {
            let pw = c.measure(&self.preedit, &st);
            c.rect(Rect::new(x + w - pw, r.cy() + 10.0, pw, 1.0), TEXT2);
        }
        if self.focused {
            c.rect(Rect::new(x + w + 1.0, r.cy() - 11.0, 2.0, 22.0), PRIMARY);
        }
        c.pop_clip();
        if self.focused {
            ctx.set_cursor_rect(x + w, r.y, 2.0, r.h);
        }
    }

    fn backspace(&mut self) -> bool {
        self.text.pop().is_some()
    }

    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<FieldEv> {
        match e {
            Event::Tap { x, y } => {
                if self.rect.contains(*x, *y) {
                    self.focus(ctx);
                } else {
                    self.blur(ctx);
                }
            }
            Event::Commit(s) if self.focused => {
                self.preedit.clear();
                self.text.push_str(s);
                ctx.redraw();
                return Some(FieldEv::Changed);
            }
            Event::Preedit(s) if self.focused => {
                self.preedit = s.clone();
                ctx.redraw();
            }
            Event::DeleteSurrounding { before, .. } if self.focused => {
                let mut left = *before as usize;
                while left > 0 {
                    match self.text.pop() {
                        Some(ch) => left = left.saturating_sub(ch.len_utf8()),
                        None => break,
                    }
                }
                ctx.redraw();
                return Some(FieldEv::Changed);
            }
            Event::Key { sym, pressed: true, text } if self.focused => match *sym {
                keys::BACKSPACE => {
                    if self.backspace() {
                        ctx.redraw();
                        return Some(FieldEv::Changed);
                    }
                }
                keys::RETURN => return Some(FieldEv::Submit),
                keys::ESCAPE => self.blur(ctx),
                _ => {
                    if let Some(t) = text {
                        self.text.push_str(t);
                        ctx.redraw();
                        return Some(FieldEv::Changed);
                    }
                }
            },
            _ => {}
        }
        None
    }
}

// ---------- диалог ----------
pub struct Dialog {
    pub title: String,
    pub message: String,
    pub buttons: Vec<Button>,
    open: bool,
    anim: Anim,
    card: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogEv {
    Button(usize),
    /// Тап мимо карточки.
    Dismiss,
}

impl Dialog {
    pub fn new(title: &str, message: &str, buttons: &[&str]) -> Dialog {
        Dialog {
            title: title.into(),
            message: message.into(),
            buttons: buttons.iter().map(|b| Button::new(b, ButtonKind::Text)).collect(),
            open: false,
            anim: Anim::new(0.0),
            card: Rect::ZERO,
        }
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn open(&mut self, ctx: &mut Ctx) {
        self.open = true;
        self.anim.set(1.0, ctx.now);
        ctx.animate();
    }
    pub fn close(&mut self, ctx: &mut Ctx) {
        self.open = false;
        self.anim.set(0.0, ctx.now);
        ctx.animate();
    }
    /// Рисовать поверх всего, после остального содержимого.
    pub fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx) {
        let t = self.anim.value(ctx.now);
        if self.anim.active(ctx.now) {
            ctx.animate();
        }
        if t <= 0.0 && !self.open {
            self.card = Rect::ZERO;
            for b in &mut self.buttons {
                b.press.hide();
            }
            return;
        }
        let b = c.bounds();
        c.rect(b, SCRIM.alpha(t));
        let w = (b.w - 48.0).min(312.0);
        let tstyle = TextStyle::regular(24.0, TEXT.alpha(t));
        let mstyle = TextStyle::regular(FS_BODY, TEXT2.alpha(t));
        let lines = c.wrap(&self.message, &mstyle, w - 48.0, 0);
        let h = 24.0 + tstyle.line_h() + 16.0 + lines.len() as f32 * mstyle.line_h() + 24.0 + 40.0 + 24.0;
        let y = b.cy() - h / 2.0 + (1.0 - t) * 12.0;
        let card = Rect::new(b.cx() - w / 2.0, y, w, h);
        self.card = card;
        c.shadow(card, R_XL, 6.0 * t);
        c.rrect(card, R_XL, SURFACE_HIGH.alpha(t));
        c.text(card.x + 24.0, card.y + 24.0, &self.title, &tstyle);
        let my = card.y + 24.0 + tstyle.line_h() + 16.0;
        for (i, l) in lines.iter().enumerate() {
            c.text(card.x + 24.0, my + i as f32 * mstyle.line_h(), l, &mstyle);
        }
        let mut right = card.right() - 24.0;
        let by = card.bottom() - 24.0 - 40.0;
        for btn in self.buttons.iter_mut().rev() {
            let bw = btn.width(c);
            btn.draw(c, ctx, Rect::new(right - bw, by, bw, 40.0));
            right -= bw + 8.0;
        }
    }
    pub fn event(&mut self, e: &Event, ctx: &mut Ctx) -> Option<DialogEv> {
        if !self.open {
            return None;
        }
        for (i, b) in self.buttons.iter_mut().enumerate() {
            if b.event(e, ctx) {
                return Some(DialogEv::Button(i));
            }
        }
        if let Event::Tap { x, y } = *e {
            if !self.card.contains(x, y) {
                return Some(DialogEv::Dismiss);
            }
        }
        None
    }
}

// ---------- мелочи ----------
/// Заголовок секции (маленький, primary).
pub fn section_header(c: &mut Canvas, r: Rect, text: &str) {
    c.text_in(Rect::new(r.x + 16.0, r.y, r.w - 32.0, r.h), text, &TextStyle::medium(FS_BODY, PRIMARY), Align::Left);
}

/// Карточка-контейнер.
pub fn card(c: &mut Canvas, r: Rect) {
    c.rrect(r, R_XL, SURFACE_CONTAINER);
}
