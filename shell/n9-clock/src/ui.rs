// Интерфейс «Часов»: светлая Breeze (Plasma Mobile), рисование tiny-skia + fontdue, координаты в dp.
use crate::model::*;
use n9_gfx::{Canvas, Color, Rect, TextStyle, Weight};
use std::collections::HashMap;
use std::time::{Duration, Instant};

type Col = [u8; 3];
const BG: Col = [0xef, 0xf0, 0xf1];
const SURF: Col = [0xfc, 0xfc, 0xfc];
const SURF_HI: Col = [0xff, 0xff, 0xff];
const SURF_HIGHEST: Col = [0xe6, 0xe8, 0xea];
const PRIMARY: Col = [0x3d, 0xae, 0xe9];
const ON_PRIMARY: Col = [0xff, 0xff, 0xff];
const TEXT: Col = [0x23, 0x26, 0x29];
const TEXT2: Col = [0x4d, 0x54, 0x56];
const MUTED: Col = [0x7f, 0x8c, 0x8d];
const SEC_CONT: Col = [0xb3, 0xdc, 0xf4];
const ON_SEC_CONT: Col = [0x06, 0x28, 0x3d];
const ERROR: Col = [0xda, 0x44, 0x53];
const LINE: Col = [0xd4, 0xd6, 0xd8];
const NAV_H: f32 = 80.0;
const CARD_H: f32 = 104.0;
const CARD_OPEN: f32 = 332.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Tab(u8),
    Fab,
    Toggle(usize),
    Expand(usize),
    Day(usize, u8),
    Melody(usize),
    Del(usize),
    EditTime(usize),
    Hours,
    Mins,
    Dial,
    PickOk,
    PickCancel,
    Key(u8),
    TStart,
    TReset,
    TPlus,
    SwMain,
    SwLap,
    SwReset,
    RingSnooze,
    RingStop,
    RingHandle,
    Vibrate(usize),
    Snooze(usize),
    Rename(usize),
}

struct Hit {
    r: [f32; 4],
    act: Act,
}

thread_local! {
    static ICONS: std::cell::RefCell<HashMap<String, Option<char>>> = std::cell::RefCell::new(HashMap::new());
}

fn icon_char(name: &str) -> Option<char> {
    ICONS.with(|m| *m.borrow_mut().entry(name.to_string()).or_insert_with(|| n9_gfx::icons::by_name(name)))
}

fn colr(c: Col) -> Color {
    Color::rgba(c[0], c[1], c[2], 255)
}

/// Холст в dp поверх n9_gfx::Canvas (CPU или запись команд для GPU).
struct Cv<'a, 'b> {
    c: &'a mut Canvas<'b>,
    s: f32,
    hits: Vec<Hit>,
    /// Зона попаданий в dp: всё, что вылезает, отсекается. None — без отсечения.
    clip: Option<[f32; 4]>,
}

impl<'a, 'b> Cv<'a, 'b> {
    fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Col) {
        self.c.rrect(Rect::new(x, y, w, h), r, colr(c));
    }
    /// Обводка по центру контура (x, y, w, h, r -- контур, lw -- толщина).
    fn rrect_line(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Col, lw: f32) {
        let k = lw / 2.0;
        self.c.stroke_rrect(Rect::new(x - k, y - k, w + lw, h + lw), r + k, lw, colr(c));
    }
    fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Col) {
        self.c.circle(cx, cy, r, colr(c));
    }
    fn circle_line(&mut self, cx: f32, cy: f32, r: f32, c: Col, lw: f32) {
        self.rrect_line(cx - r, cy - r, 2.0 * r, 2.0 * r, r, c, lw);
    }
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, lw: f32, c: Col) {
        self.c.line(x0, y0, x1, y1, lw, colr(c));
    }
    /// Дуга от верха по часовой: a0, sweep -- в долях оборота.
    fn arc(&mut self, cx: f32, cy: f32, r: f32, lw: f32, a0: f32, sweep: f32, c: Col) {
        self.c.arc(cx, cy, r, lw, a0, sweep, colr(c));
    }
    fn width(&mut self, t: &str, dp: f32, med: bool) -> f32 {
        self.c.measure(t, &TextStyle::new(dp, if med { Weight::Medium } else { Weight::Regular }, Color::WHITE))
    }
    /// Текст: x -- левый край (align 0), центр (1) или правый (2); cy -- вертикальный центр прописных.
    fn text(&mut self, x: f32, cy: f32, t: &str, dp: f32, c: Col, med: bool, align: u8) {
        let s = self.s;
        let w = self.width(t, dp, med);
        let x0 = match align {
            1 => x - w / 2.0,
            2 => x - w,
            _ => x,
        };
        let st = TextStyle::new(dp, if med { Weight::Medium } else { Weight::Regular }, colr(c));
        let px = (dp * s).round().max(1.0) as u32;
        let font = med as u8;
        let (asc, desc) = (self.c.gfx().fonts.ascent(font, px), self.c.gfx().fonts.descent(font, px));
        // базовая линия как раньше: центр прописных = cy (0.357 em над базой)
        let base = cy * s + 0.357 * px as f32;
        let lh = st.line_h() * s;
        let top = (base - asc - (lh - (asc - desc)) / 2.0) / s;
        self.c.text(x0, top, t, &st);
    }
    fn icon(&mut self, cx: f32, cy: f32, name: &str, dp: f32, c: Col) {
        let Some(ch) = icon_char(name) else { return };
        self.c.icon(ch, cx, cy, dp, colr(c));
    }
    fn hit(&mut self, x: f32, y: f32, w: f32, h: f32, act: Act) {
        let (x, y, w, h) = if let Some([cx, cy, cw, ch]) = self.clip {
            let x0 = x.max(cx);
            let y0 = y.max(cy);
            let x1 = (x + w).min(cx + cw);
            let y1 = (y + h).min(cy + ch);
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            (x0, y0, x1 - x0, y1 - y0)
        } else {
            (x, y, w, h)
        };
        self.hits.push(Hit { r: [x, y, w, h], act });
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Alarm = 0,
    Clock = 1,
    Timer = 2,
    Stopwatch = 3,
}

#[derive(Clone, PartialEq)]
pub enum RingSrc {
    Alarm(u32),
    Timer,
}
pub struct Ring {
    pub src: RingSrc,
    pub label: String,
    pub snooze_min: u32,
}

struct Edit {
    idx: Option<usize>, // None — новый
    alarm: Alarm,
    minutes: bool,
}

struct Press {
    x0: f32,
    y0: f32,
    act: Option<Act>,
    moved: bool,
    scroll0: f32,
}

pub struct Ui {
    hits: Vec<Hit>,
    pub tab: Tab,
    pub alarms: Vec<Alarm>,
    pub expanded: Option<usize>,
    edit: Option<Edit>,
    pub timer: TimerFile,
    pub digits: String,
    sw_acc: Duration,
    sw_start: Option<Instant>,
    laps: Vec<Duration>,
    pub ring: Option<Ring>,
    ring_dx: f32,
    pub quit: bool,
    pub persist: bool,
    scroll: f32,
    max_scroll: f32,
    dial: (f32, f32, f32),
    press: Option<Press>,
    pub sounds: Vec<(String, String)>,
    pub now_ms: i64,
    drawn_key: i64,
    pub lh: f32,
    renaming: Option<usize>,
    rename_buf: String,
}

/// Русское имя мелодии. Известные stem — по карте, иначе фраза с большой буквы, не сырой английский stem.
fn pretty(stem: &str) -> String {
    let s = stem.to_lowercase();
    if s.contains("bell") {
        return "Колокол".into();
    }
    if s.contains("alarm") {
        return "Будильник".into();
    }
    if s.contains("phone") {
        return "Телефон".into();
    }
    if s.contains("message") {
        return "Сообщение".into();
    }
    if s.contains("complete") {
        return "Готово".into();
    }
    if s.contains("window") || s.contains("attention") {
        return "Внимание".into();
    }
    "Мелодия".into()
}

pub fn scan_sounds() -> Vec<(String, String)> {
    let mut v = vec![(String::new(), "Стандартная".to_string())];
    let home = std::env::var("HOME").unwrap_or_default();
    for dir in [
        format!("{home}/.config/n9/sounds"),
        "/usr/share/sounds/freedesktop/stereo".to_string(),
        "/usr/share/sounds/ocean/stereo".to_string(),
    ] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut names: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            let stem = p.file_stem().and_then(|e| e.to_str()).unwrap_or("");
            // для будильника подходят только долгие/выразительные мелодии
            let ok = ["oga", "ogg", "wav", "mp3", "flac"].contains(&ext)
                && ["alarm", "bell", "phone", "message", "complete", "window-attention"].iter().any(|k| stem.contains(k));
            if ok && !v.iter().any(|(_, n)| *n == pretty(stem)) {
                v.push((p.to_string_lossy().into_owned(), pretty(stem)));
            }
        }
    }
    v
}

impl Ui {
    pub fn new(persist: bool) -> Self {
        let mut u = Ui {
            hits: vec![],
            tab: Tab::Alarm,
            alarms: vec![],
            expanded: None,
            edit: None,
            timer: TimerFile::default(),
            digits: String::new(),
            sw_acc: Duration::ZERO,
            sw_start: None,
            laps: vec![],
            ring: None,
            ring_dx: 0.0,
            quit: false,
            persist,
            scroll: 0.0,
            max_scroll: 0.0,
            dial: (0.0, 0.0, 140.0),
            press: None,
            sounds: vec![],
            now_ms: now_ms(),
            drawn_key: i64::MIN,
            lh: 816.0,
            renaming: None,
            rename_buf: String::new(),
        };
        if persist {
            u.alarms = load_alarms();
            u.timer = load_timer();
            u.sounds = scan_sounds();
            if u.timer.total > 0 {
                u.digits = digits_of(u.timer.total);
            }
        } else {
            u.sounds = vec![(String::new(), "Стандартная".into()), ("x".into(), "Колокол".into())];
        }
        u
    }

    pub fn demo(&mut self) {
        let mut a = Alarm::new(1, 7, 0);
        a.days = 0x1f;
        let mut b = Alarm::new(2, 9, 30);
        b.days = 0x60;
        b.enabled = false;
        let c = Alarm::new(3, 6, 15);
        let mut d = Alarm::new(4, 22, 45);
        d.days = 0x7f;
        d.enabled = false;
        self.alarms = vec![a, b, c, d];
    }

    fn save(&self) {
        if self.persist {
            save_alarms(&self.alarms);
        }
    }
    fn save_timer(&self) {
        if self.persist {
            save_timer(&self.timer);
        }
    }

    // ---------- время / перерисовка ----------
    fn sw_elapsed(&self) -> Duration {
        self.sw_acc + self.sw_start.map(|s| s.elapsed()).unwrap_or_default()
    }
    fn timer_running(&self) -> bool {
        self.timer.end_ms > 0
    }
    /// Ключ видимого содержимого: меняется — нужна перерисовка.
    fn key(&self) -> i64 {
        if self.ring.is_some() || self.edit.is_some() {
            return self.now_ms / 60000;
        }
        match self.tab {
            Tab::Timer if self.timer_running() => (self.timer.end_ms - self.now_ms).max(0) / 1000 + 1_000_000_000,
            Tab::Stopwatch if self.sw_start.is_some() => self.sw_elapsed().as_millis() as i64 / 100 + 2_000_000_000,
            Tab::Clock => self.now_ms / 1000 + 3_000_000_000,
            _ => self.now_ms / 60000,
        }
    }
    /// Обновить время; true — картинка устарела.
    pub fn tick(&mut self) -> bool {
        self.now_ms = now_ms();
        if self.timer.end_ms > 0 && self.now_ms >= self.timer.end_ms {
            self.timer.end_ms = 0;
            self.timer.left_ms = 0;
            self.save_timer();
        }
        self.key() != self.drawn_key
    }
    /// Через сколько мс нужно проснуться ради перерисовки (None — только по событиям).
    pub fn timeout_ms(&self) -> i32 {
        let now = now_ms();
        let t = if self.ring.is_none() && self.edit.is_none() {
            match self.tab {
                Tab::Timer if self.timer_running() => Some((self.timer.end_ms - now).rem_euclid(1000)),
                Tab::Stopwatch if self.sw_start.is_some() => {
                    Some(100 - (self.sw_elapsed().as_millis() as i64 % 100))
                }
                Tab::Clock => Some(1000 - (now % 1000)),
                _ => None,
            }
        } else {
            None
        };
        let t = t.unwrap_or_else(|| 60000 - now % 60000);
        (t.max(1) + 3) as i32
    }

    // ---------- ввод ----------
    fn hit_at(&self, x: f32, y: f32) -> Option<Act> {
        self.hits
            .iter()
            .rev()
            .find(|h| x >= h.r[0] && x < h.r[0] + h.r[2] && y >= h.r[1] && y < h.r[1] + h.r[3])
            .map(|h| h.act)
    }
    /// Возвращает true — нужна перерисовка.
    pub fn down(&mut self, x: f32, y: f32) -> bool {
        let act = self.hit_at(x, y);
        self.press = Some(Press { x0: x, y0: y, act, moved: false, scroll0: self.scroll });
        match act {
            Some(Act::Dial) => {
                self.dial_set(x, y);
                true
            }
            // подсветка нажатой кнопки
            Some(_) => true,
            None => false,
        }
    }
    pub fn motion(&mut self, x: f32, y: f32) -> bool {
        let Some(p) = &mut self.press else { return false };
        match p.act {
            Some(Act::Dial) => {
                self.dial_set(x, y);
                true
            }
            Some(Act::RingHandle) => {
                let lim = 320.0 / 2.0 - 36.0 - 8.0;
                self.ring_dx = (x - p.x0).clamp(-lim, lim);
                true
            }
            _ => {
                let became = !p.moved && ((y - p.y0).abs() > 8.0 || (x - p.x0).abs() > 8.0);
                if became {
                    p.moved = true;
                }
                if p.moved && self.max_scroll > 0.0 {
                    let ns = (p.scroll0 - (y - p.y0)).clamp(0.0, self.max_scroll);
                    let ch = ns != self.scroll;
                    self.scroll = ns;
                    return ch || became;
                }
                became
            }
        }
    }
    pub fn up(&mut self) -> bool {
        let Some(p) = self.press.take() else { return false };
        match p.act {
            Some(Act::Dial) => {
                if let Some(e) = &mut self.edit {
                    if !e.minutes {
                        e.minutes = true; // выбрали час — переходим к минутам
                    }
                }
                true
            }
            Some(Act::RingHandle) => {
                let th = 80.0;
                let dx = self.ring_dx;
                self.ring_dx = 0.0;
                if dx <= -th {
                    self.tap(Act::RingSnooze);
                } else if dx >= th {
                    self.tap(Act::RingStop);
                }
                true
            }
            Some(a) if !p.moved => {
                self.tap(a);
                true
            }
            // палец ушёл — снять подсветку, действие не выполнять
            Some(_) => true,
            _ => false,
        }
    }
    pub fn cancel(&mut self) {
        self.press = None;
        self.ring_dx = 0.0;
    }

    /// Правая кнопка мыши: тот же tap, что отпускание пальца без сдвига.
    pub fn right_tap(&mut self, x: f32, y: f32) -> bool {
        let _ = self.down(x, y);
        self.up()
    }

    /// Колесо: список будильников или мировых часов.
    pub fn scroll_list(&mut self, dy: f32) -> bool {
        let allow = matches!(self.tab, Tab::Alarm | Tab::Clock) && self.edit.is_none() && self.ring.is_none();
        if !allow || self.max_scroll <= 0.0 || dy == 0.0 {
            return false;
        }
        let ns = (self.scroll + dy).clamp(0.0, self.max_scroll);
        if ns == self.scroll {
            return false;
        }
        self.scroll = ns;
        true
    }

    pub fn wants_keyboard(&self) -> bool {
        self.renaming.is_some()
    }

    pub fn type_char(&mut self, ch: char) -> bool {
        if self.renaming.is_none() || ch.is_control() {
            return false;
        }
        if self.rename_buf.chars().count() >= 40 {
            return false;
        }
        self.rename_buf.push(ch);
        true
    }

    pub fn type_backspace(&mut self) -> bool {
        if self.renaming.is_none() {
            return false;
        }
        self.rename_buf.pop().is_some()
    }

    /// Enter сохраняет имя. Пустое имя снова показывает дни или «Сегодня», время не трогает.
    pub fn type_enter(&mut self) -> bool {
        let Some(i) = self.renaming.take() else { return false };
        if let Some(a) = self.alarms.get_mut(i) {
            a.label = self.rename_buf.trim().to_string();
        }
        self.rename_buf.clear();
        self.save();
        true
    }

    fn dial_set(&mut self, x: f32, y: f32) {
        let (cx, cy, r) = self.dial;
        let (dx, dy) = (x - cx, y - cy);
        let mut a = dx.atan2(-dy).to_degrees();
        if a < 0.0 {
            a += 360.0;
        }
        let dist = (dx * dx + dy * dy).sqrt();
        let Some(e) = &mut self.edit else { return };
        if e.minutes {
            e.alarm.minute = ((a / 6.0).round() as u32 % 60) as u8;
        } else {
            let i = (a / 30.0).round() as u32 % 12;
            // середина внутреннего (0.40 r) и внешнего (0.76 r) колец
            let mid = r * 0.58;
            e.alarm.hour = if dist < mid { if i == 0 { 0 } else { 12 + i as u8 } } else if i == 0 { 12 } else { i as u8 };
        }
    }

    fn preview(&self, path: &str) {
        if self.persist {
            let p = if path.is_empty() { crate::DEFAULT_SOUND.to_string() } else { path.to_string() };
            crate::spawn_play(&p, 0.6);
        }
    }

    fn tap(&mut self, act: Act) {
        // другое касание закрывает поле имени и сохраняет его; повтор того же поля набор не стирает
        if let Some(cur) = self.renaming {
            let same = matches!(act, Act::Rename(i) if i == cur);
            if !same {
                self.type_enter();
            }
        }
        match act {
            Act::Tab(t) => {
                self.tab = [Tab::Alarm, Tab::Clock, Tab::Timer, Tab::Stopwatch][t as usize % 4];
                self.scroll = 0.0;
            }
            Act::Fab => {
                let tm = local_tm(now_secs());
                let mut a = Alarm::new(next_id(&self.alarms), tm.tm_hour as u8, tm.tm_min as u8);
                a.enabled = true;
                self.edit = Some(Edit { idx: None, alarm: a, minutes: false });
            }
            Act::Toggle(i) => {
                if let Some(a) = self.alarms.get_mut(i) {
                    a.enabled = !a.enabled;
                    self.save();
                }
            }
            Act::Expand(i) => self.expanded = if self.expanded == Some(i) { None } else { Some(i) },
            Act::Day(i, d) => {
                if let Some(a) = self.alarms.get_mut(i) {
                    a.days ^= 1 << d;
                    self.save();
                }
            }
            Act::Melody(i) => {
                let cur = self.alarms.get(i).map(|a| a.sound.clone()).unwrap_or_default();
                let pos = self.sounds.iter().position(|(p, _)| *p == cur).unwrap_or(0);
                let (np, _) = self.sounds[(pos + 1) % self.sounds.len()].clone();
                self.preview(&np);
                if let Some(a) = self.alarms.get_mut(i) {
                    a.sound = np;
                    self.save();
                }
            }
            Act::Del(i) => {
                if i < self.alarms.len() {
                    self.alarms.remove(i);
                    self.expanded = None;
                    if self.renaming == Some(i) {
                        self.renaming = None;
                        self.rename_buf.clear();
                    } else if let Some(r) = self.renaming {
                        if r > i {
                            self.renaming = Some(r - 1);
                        }
                    }
                    self.save();
                }
            }
            Act::Vibrate(i) => {
                if let Some(a) = self.alarms.get_mut(i) {
                    a.vibrate = !a.vibrate;
                    self.save();
                }
            }
            Act::Snooze(i) => {
                if let Some(a) = self.alarms.get_mut(i) {
                    a.snooze_min = match a.snooze_min {
                        5 => 10,
                        10 => 15,
                        15 => 30,
                        _ => 5,
                    };
                    self.save();
                }
            }
            Act::Rename(i) => {
                if self.renaming != Some(i) {
                    if let Some(a) = self.alarms.get(i) {
                        self.rename_buf = a.label.clone();
                        self.renaming = Some(i);
                    }
                }
            }
            Act::EditTime(i) => {
                if let Some(a) = self.alarms.get(i) {
                    self.edit = Some(Edit { idx: Some(i), alarm: a.clone(), minutes: false });
                }
            }
            Act::Hours => {
                if let Some(e) = &mut self.edit {
                    e.minutes = false
                }
            }
            Act::Mins => {
                if let Some(e) = &mut self.edit {
                    e.minutes = true
                }
            }
            Act::PickOk => {
                if let Some(mut e) = self.edit.take() {
                    e.alarm.enabled = true;
                    match e.idx {
                        Some(i) if i < self.alarms.len() => self.alarms[i] = e.alarm,
                        _ => {
                            self.alarms.push(e.alarm);
                            self.expanded = Some(self.alarms.len() - 1);
                        }
                    }
                    self.alarms.sort_by_key(|a| (a.hour, a.minute));
                    self.save();
                }
            }
            Act::PickCancel => self.edit = None,
            Act::Key(k) => {
                match k {
                    11 => {
                        self.digits.pop();
                    }
                    10 => {
                        if self.digits.len() <= 4 && !self.digits.is_empty() {
                            self.digits.push_str("00")
                        }
                    }
                    d => {
                        if self.digits.len() < 6 && !(self.digits.is_empty() && d == 0) {
                            self.digits.push((b'0' + d) as char)
                        }
                    }
                }
            }
            Act::TStart => {
                let now = now_ms();
                if self.timer.end_ms > 0 {
                    self.timer.left_ms = (self.timer.end_ms - now).max(1);
                    self.timer.end_ms = 0;
                } else if self.timer.left_ms > 0 {
                    self.timer.end_ms = now + self.timer.left_ms;
                    self.timer.left_ms = 0;
                } else {
                    let total = digits_secs(&self.digits);
                    if total > 0 {
                        self.timer.total = total;
                        self.timer.end_ms = now + total as i64 * 1000;
                    }
                }
                self.save_timer();
            }
            Act::TReset => {
                self.timer.end_ms = 0;
                self.timer.left_ms = 0;
                self.save_timer();
            }
            Act::TPlus => {
                if self.timer.end_ms > 0 {
                    self.timer.end_ms += 60000;
                    self.timer.total += 60;
                } else if self.timer.left_ms > 0 {
                    self.timer.left_ms += 60000;
                    self.timer.total += 60;
                }
                self.save_timer();
            }
            Act::SwMain => {
                if let Some(s) = self.sw_start.take() {
                    self.sw_acc += s.elapsed();
                } else {
                    self.sw_start = Some(Instant::now());
                }
            }
            Act::SwLap => {
                if self.sw_start.is_some() {
                    self.laps.push(self.sw_elapsed());
                }
            }
            Act::SwReset => {
                self.sw_acc = Duration::ZERO;
                self.sw_start = None;
                self.laps.clear();
            }
            Act::RingSnooze => {
                if let Some(r) = &self.ring {
                    if self.persist {
                        match r.src {
                            RingSrc::Alarm(id) => {
                                let mut s = load_snoozes();
                                s.retain(|x| x.id != id);
                                s.push(Snooze { id, at: now_secs() + r.snooze_min as i64 * 60 });
                                save_snoozes(&s);
                            }
                            RingSrc::Timer => {
                                let mut t = load_timer();
                                t.end_ms = now_ms() + 60000;
                                t.left_ms = 0;
                                save_timer(&t);
                            }
                        }
                    }
                }
                self.quit = true;
            }
            Act::RingStop => self.quit = true,
            Act::RingHandle | Act::Dial => {}
        }
    }

    // ---------- рисование ----------
    pub fn draw(&mut self, canvas: &mut Canvas, lw: f32, lh: f32) {
        self.now_ms = now_ms();
        self.lh = lh;
        canvas.clear(colr(BG));
        let s = canvas.scale;
        let mut cv = Cv { c: canvas, s, hits: vec![], clip: None };
        if self.ring.is_some() {
            self.draw_ring(&mut cv, lw, lh);
        } else if self.edit.is_some() {
            self.draw_picker(&mut cv, lw, lh);
        } else {
            match self.tab {
                Tab::Alarm => self.draw_alarms(&mut cv, lw, lh),
                Tab::Clock => self.draw_clock(&mut cv, lw, lh),
                Tab::Timer => self.draw_timer(&mut cv, lw, lh),
                Tab::Stopwatch => self.draw_sw(&mut cv, lw, lh),
            }
            self.draw_nav(&mut cv, lw, lh);
        }
        self.hits = std::mem::take(&mut cv.hits);
        self.drawn_key = self.key();
    }

    /// Палец ещё на кнопке и не уехал в прокрутку.
    fn hot(&self, act: Act) -> bool {
        matches!(&self.press, Some(p) if !p.moved && p.act == Some(act))
    }
    /// Нажатие: заливка #b3dcf4 и тёмные чернила, чтобы подпись не пропала.
    fn btn(&self, act: Act, fill: Col, ink: Col) -> (Col, Col) {
        if self.hot(act) { (SEC_CONT, ON_SEC_CONT) } else { (fill, ink) }
    }

    fn draw_nav(&self, cv: &mut Cv, lw: f32, lh: f32) {
        let y0 = lh - NAV_H;
        cv.rrect(0.0, y0, lw, NAV_H, 0.0, SURF);
        cv.rrect_line(0.0, y0, lw, NAV_H, 0.0, LINE, 1.0);
        let items = [("alarm", "Будильник"), ("schedule", "Часы"), ("hourglass_empty", "Таймер"), ("timer", "Секундомер")];
        let w = lw / 4.0;
        for (i, (ic, name)) in items.iter().enumerate() {
            let cx = w * (i as f32 + 0.5);
            let sel = self.tab as usize == i;
            let hot = self.hot(Act::Tab(i as u8));
            if sel || hot {
                cv.rrect(cx - 32.0, y0 + 12.0, 64.0, 32.0, 16.0, SEC_CONT);
            }
            cv.icon(cx, y0 + 28.0, ic, 24.0, if sel || hot { ON_SEC_CONT } else { TEXT2 });
            cv.text(cx, y0 + 62.0, name, 12.0, if sel || hot { TEXT } else { TEXT2 }, true, 1);
            cv.hit(w * i as f32, y0, w, NAV_H, Act::Tab(i as u8));
        }
    }

    fn next_alarm_text(&self) -> String {
        let now = now_secs();
        let best = self.alarms.iter().filter(|a| a.enabled).filter_map(|a| next_fire(a, now)).min();
        match best {
            Some(t) => format!("Звонок через {}", fmt_delta(t - now)),
            None => "Нет включённых будильников".to_string(),
        }
    }

    fn draw_alarms(&mut self, cv: &mut Cv, lw: f32, lh: f32) {
        let now = now_secs();
        let top = 112.0;
        // верх «+»: список кончается выше кнопки и выше полосы вкладок
        let fab_top = lh - NAV_H - 16.0 - 64.0;
        let clip_y = top - 8.0;
        let clip_h = (fab_top - clip_y).max(0.0);
        cv.c.push_clip(Rect::new(0.0, clip_y, lw, clip_h));
        cv.clip = Some([0.0, clip_y, lw, clip_h]);
        let mut y = top - self.scroll;
        let mut total = 0.0;
        for i in 0..self.alarms.len() {
            let a = self.alarms[i].clone();
            let open = self.expanded == Some(i);
            let h = if open { CARD_OPEN } else { CARD_H };
            total += h + 8.0;
            // y < верх «+»: карточка не рисуется поверх кнопки
            if y + h > clip_y && y < fab_top {
                self.draw_card(cv, i, &a, 16.0, y, lw - 32.0, h, open, now);
            }
            y += h + 8.0;
        }
        cv.c.pop_clip();
        cv.clip = None;
        // при полной прокрутке низ последней карточки (без хвостового зазора) на уровне верха «+»
        let content = (total - 8.0).max(0.0);
        let view = (fab_top - top).max(0.0);
        self.max_scroll = (content - view).max(0.0);
        self.scroll = self.scroll.min(self.max_scroll);
        if self.alarms.is_empty() {
            cv.icon(lw / 2.0, 300.0, "alarm_add", 56.0, MUTED);
            cv.text(lw / 2.0, 360.0, "Нет будильников", 18.0, TEXT2, false, 1);
        }
        // шапка поверх прокрутки
        cv.rrect(0.0, 0.0, lw, top - 8.0, 0.0, BG);
        cv.text(24.0, 52.0, "Будильник", 32.0, TEXT, false, 0);
        let nt = self.next_alarm_text();
        cv.text(24.0, 88.0, &nt, 15.0, TEXT2, true, 0);
        // FAB
        let (fx, fy) = (lw - 16.0 - 64.0, lh - NAV_H - 16.0 - 64.0);
        let (ff, fi) = self.btn(Act::Fab, PRIMARY, ON_PRIMARY);
        cv.rrect(fx, fy, 64.0, 64.0, 20.0, ff);
        cv.icon(fx + 32.0, fy + 32.0, "add", 32.0, fi);
        cv.hit(fx, fy, 64.0, 64.0, Act::Fab);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_card(&self, cv: &mut Cv, i: usize, a: &Alarm, x: f32, y: f32, w: f32, h: f32, open: bool, now: i64) {
        let card_hot = self.hot(Act::Expand(i));
        cv.rrect(x, y, w, h, 28.0, if card_hot { SEC_CONT } else { SURF });
        cv.rrect_line(x, y, w, h, 28.0, LINE, 1.0);
        cv.hit(x, y, w, h, Act::Expand(i));
        let col = if a.enabled { TEXT } else { MUTED };
        let t = format!("{:02}:{:02}", a.hour, a.minute);
        cv.text(x + 24.0, y + 40.0, &t, 46.0, col, false, 0);
        // до подписи имени (y+56): низ цифр не перехватывает переименование
        cv.hit(x, y, 190.0, 52.0, Act::EditTime(i));
        let sub = if a.days == 0 {
            let tn = next_fire(a, now);
            match tn {
                Some(t) if local_tm(t).tm_yday == local_tm(now).tm_yday && local_tm(t).tm_year == local_tm(now).tm_year => {
                    "Сегодня".to_string()
                }
                _ => "Завтра".to_string(),
            }
        } else {
            days_summary(a.days)
        };
        let sub = if a.label.is_empty() { sub } else { format!("{}, {}", a.label, sub) };
        // подпись имени — отдельная зона; пустое имя оставляет дни/«Сегодня» и не затирает время
        let name_w = (w - 112.0).max(48.0);
        if self.renaming == Some(i) {
            let fx = x + 16.0;
            let fy = y + 58.0;
            cv.rrect(fx, fy, name_w, 40.0, 10.0, SURF_HI);
            cv.rrect_line(fx, fy, name_w, 40.0, 10.0, PRIMARY, 1.5);
            let raw = if self.rename_buf.is_empty() { "Название".to_string() } else { self.rename_buf.clone() };
            let shown = fit_label(cv, &raw, name_w - 16.0, 14.0, false);
            let col = if self.rename_buf.is_empty() { MUTED } else { TEXT };
            cv.text(fx + 8.0, fy + 20.0, &shown, 14.0, col, false, 0);
        } else {
            let shown = fit_label(cv, &sub, name_w - 8.0, 14.0, false);
            cv.text(x + 24.0, y + 78.0, &shown, 14.0, if a.enabled { TEXT2 } else { MUTED }, false, 0);
        }
        cv.hit(x + 12.0, y + 56.0, name_w, 48.0, Act::Rename(i));
        // переключатель: вкл #3daee9, выкл #d4d6d8, ползунок белый
        let (sx, sy) = (x + w - 24.0 - 52.0, y + 24.0);
        if a.enabled {
            cv.rrect(sx, sy, 52.0, 32.0, 16.0, PRIMARY);
            cv.circle(sx + 36.0, sy + 16.0, 12.0, ON_PRIMARY);
        } else {
            cv.rrect(sx, sy, 52.0, 32.0, 16.0, LINE);
            cv.circle(sx + 16.0, sy + 16.0, 12.0, ON_PRIMARY);
            cv.circle_line(sx + 16.0, sy + 16.0, 12.0, MUTED, 1.0);
        }
        cv.hit(sx - 8.0, sy - 8.0, 68.0, 48.0, Act::Toggle(i));
        cv.icon(x + w - 24.0 - 26.0, y + 84.0, if open { "expand_less" } else { "expand_more" }, 24.0, TEXT2);
        if open {
            // дни: «Пн»…«Вс», зона не ниже 48 по высоте; ширина — весь ряд (на 393 dp шаг около 51)
            let step = w / 7.0;
            for d in 0..7u8 {
                let cx = x + step * (d as f32 + 0.5);
                let cy = y + 128.0;
                let on = a.days >> d & 1 == 1;
                let hot = self.hot(Act::Day(i, d));
                let label = DAYS_RU[d as usize];
                let mut dp = 14.0;
                if cv.width(label, dp, true) > step - 6.0 {
                    dp = 12.0;
                }
                let bw = (step - 4.0).max(28.0);
                if on || hot {
                    cv.rrect(cx - bw / 2.0, cy - 20.0, bw, 40.0, 20.0, SEC_CONT);
                    cv.text(cx, cy, label, dp, ON_SEC_CONT, true, 1);
                } else {
                    cv.rrect_line(cx - bw / 2.0, cy - 20.0, bw, 40.0, 20.0, MUTED, 1.2);
                    cv.text(cx, cy, label, dp, TEXT2, false, 1);
                }
                cv.hit(cx - step / 2.0, cy - 24.0, step, 48.0, Act::Day(i, d));
            }
            // мелодия
            let ry = y + 164.0;
            cv.line(x + 20.0, ry, x + w - 20.0, ry, 1.0, LINE);
            let mel = self.hot(Act::Melody(i));
            if mel {
                cv.rrect(x + 12.0, ry + 6.0, w - 24.0, 40.0, 12.0, SEC_CONT);
            }
            let sname = self.sounds.iter().find(|(p, _)| *p == a.sound).map(|(_, n)| n.clone()).unwrap_or_else(|| "Своя мелодия".into());
            let sname = fit_label(cv, &sname, w - 96.0, 15.0, false);
            cv.icon(x + 36.0, ry + 26.0, "music_note", 24.0, if mel { ON_SEC_CONT } else { TEXT2 });
            cv.text(x + 64.0, ry + 26.0, &sname, 15.0, if mel { ON_SEC_CONT } else { TEXT }, false, 0);
            cv.hit(x, ry, w, 52.0, Act::Melody(i));
            let vy = ry + 52.0;
            let vib = self.hot(Act::Vibrate(i));
            if vib {
                cv.rrect(x + 12.0, vy + 4.0, w - 24.0, 44.0, 12.0, SEC_CONT);
            }
            cv.icon(x + 36.0, vy + 26.0, "vibration", 24.0, if vib { ON_SEC_CONT } else { TEXT2 });
            cv.text(x + 64.0, vy + 26.0, "Вибрация", 15.0, if vib { ON_SEC_CONT } else { TEXT }, false, 0);
            let (tx, ty) = (x + w - 24.0 - 52.0, vy + 10.0);
            if a.vibrate {
                cv.rrect(tx, ty, 52.0, 32.0, 16.0, PRIMARY);
                cv.circle(tx + 36.0, ty + 16.0, 12.0, ON_PRIMARY);
            } else {
                cv.rrect(tx, ty, 52.0, 32.0, 16.0, LINE);
                cv.circle(tx + 16.0, ty + 16.0, 12.0, ON_PRIMARY);
                cv.circle_line(tx + 16.0, ty + 16.0, 12.0, MUTED, 1.0);
            }
            cv.hit(x, vy, w, 52.0, Act::Vibrate(i));
            let ry = vy + 52.0;
            let del = self.hot(Act::Del(i));
            let sn = self.hot(Act::Snooze(i));
            if del {
                cv.rrect(x + 12.0, ry + 4.0, w * 0.5 - 16.0, 44.0, 12.0, SEC_CONT);
            }
            if sn {
                cv.rrect(x + w * 0.5, ry + 4.0, w * 0.5 - 12.0, 44.0, 12.0, SEC_CONT);
            }
            let dc = if del { ON_SEC_CONT } else { ERROR };
            cv.icon(x + 36.0, ry + 26.0, "delete", 24.0, dc);
            cv.text(x + 64.0, ry + 26.0, "Удалить", 15.0, dc, false, 0);
            let snooze = format!("Отложить: {} мин", a.snooze_min);
            let snooze = fit_label(cv, &snooze, w * 0.5 - 28.0, 14.0, false);
            cv.text(x + w - 20.0, ry + 26.0, &snooze, 14.0, if sn { ON_SEC_CONT } else { TEXT }, false, 2);
            cv.hit(x, ry, w * 0.5, 52.0, Act::Del(i));
            cv.hit(x + w * 0.5, ry, w * 0.5, 52.0, Act::Snooze(i));
        }
    }

    fn draw_picker(&mut self, cv: &mut Cv, lw: f32, lh: f32) {
        let (h, m, minutes) = {
            let e = self.edit.as_ref().unwrap();
            (e.alarm.hour, e.alarm.minute, e.minutes)
        };
        cv.text(lw / 2.0, 60.0, "Выберите время", 15.0, TEXT2, true, 1);
        let (cw, ch) = (112.0, 100.0);
        let x0 = (lw - (cw * 2.0 + 24.0)) / 2.0;
        let y0 = 96.0;
        for (k, (v, sel)) in [(h, !minutes), (m, minutes)].iter().enumerate() {
            let x = x0 + k as f32 * (cw + 24.0);
            let act = if k == 0 { Act::Hours } else { Act::Mins };
            let (fill, ink) = if *sel { self.btn(act, PRIMARY, ON_PRIMARY) } else { self.btn(act, SURF_HI, TEXT) };
            cv.rrect(x, y0, cw, ch, 20.0, fill);
            cv.text(x + cw / 2.0, y0 + ch / 2.0, &format!("{:02}", v), 64.0, ink, false, 1);
            cv.hit(x, y0, cw, ch, act);
        }
        cv.text(lw / 2.0, y0 + ch / 2.0 - 4.0, ":", 60.0, TEXT, false, 1);
        // циферблат: внешний радиус больше, внутренний меньше; кегль внутреннего меньше внешнего
        let by_lim = lh - 40.0 - 56.0;
        let r_fit = ((by_lim - 16.0 - 210.0) / 2.0).min(lw / 2.0 - 12.0);
        let r = if r_fit > 90.0 { r_fit.min(156.0) } else { 120.0 };
        let cy = if 410.0 + r < by_lim - 8.0 { 410.0 } else { (210.0 + by_lim - 8.0) / 2.0 };
        let cx = lw / 2.0;
        self.dial = (cx, cy, r);
        cv.circle(cx, cy, r, SURF_HI);
        cv.circle_line(cx, cy, r, LINE, 1.0);
        cv.hit(cx - r - 10.0, cy - r - 10.0, 2.0 * r + 20.0, 2.0 * r + 20.0, Act::Dial);
        let or_ = r * 0.76;
        let ir = r * 0.40;
        let outer_dp = 18.0;
        let inner_dp = 12.0;
        let (sel_ang, sel_r, bubble_r, bubble_dp) = if minutes {
            (m as f32 * 6.0, or_, 24.0, 16.0)
        } else if h == 0 || h > 12 {
            ((h % 12) as f32 * 30.0, ir, 18.0, inner_dp)
        } else {
            ((h % 12) as f32 * 30.0, or_, 24.0, 16.0)
        };
        let (sx, sy) = polar(cx, cy, sel_r, sel_ang);
        if minutes {
            let half = cv.width("00", 16.0, false) / 2.0 + 2.0;
            for k in 0..12 {
                let ang = k as f32 * 30.0;
                let mark = (k as u8) * 5;
                if m == mark {
                    continue;
                }
                let rad = nudge_radius(or_, ang, sel_ang, bubble_r, half);
                let (x, y) = polar(cx, cy, rad, ang);
                cv.text(x, y, &format!("{:02}", mark), 16.0, TEXT, false, 1);
            }
        } else {
            let half_o = cv.width("12", outer_dp, true) / 2.0 + 2.0;
            let half_i = cv.width("00", inner_dp, false) / 2.0 + 2.0;
            for k in 0..12 {
                let ang = k as f32 * 30.0;
                let ov = if k == 0 { 12 } else { k as u8 };
                let iv = if k == 0 { 0 } else { 12 + k as u8 };
                if h != ov {
                    let rad = if sel_r == or_ { nudge_radius(or_, ang, sel_ang, bubble_r, half_o) } else { or_ };
                    let (ox, oy) = polar(cx, cy, rad, ang);
                    cv.text(ox, oy, &format!("{}", ov), outer_dp, TEXT, false, 1);
                }
                if h != iv {
                    let rad = if sel_r == ir { nudge_radius(ir, ang, sel_ang, bubble_r, half_i) } else { ir };
                    let (ix, iy) = polar(cx, cy, rad, ang);
                    cv.text(ix, iy, &format!("{:02}", iv), inner_dp, TEXT2, false, 1);
                }
            }
        }
        cv.line(cx, cy, sx, sy, 2.0, PRIMARY);
        cv.circle(cx, cy, 5.0, PRIMARY);
        cv.circle(sx, sy, bubble_r, PRIMARY);
        let shown = if minutes { format!("{:02}", m) } else if sel_r == ir { format!("{:02}", h) } else { format!("{}", h) };
        cv.text(sx, sy, &shown, bubble_dp, ON_PRIMARY, true, 1);
        // кнопки
        let by = lh - 40.0 - 56.0;
        let (cf, ci) = self.btn(Act::PickCancel, SURF_HI, PRIMARY);
        cv.rrect(24.0, by, 140.0, 56.0, 28.0, cf);
        cv.text(24.0 + 70.0, by + 28.0, "Отмена", 16.0, ci, true, 1);
        cv.hit(24.0, by, 140.0, 56.0, Act::PickCancel);
        let (of, oi) = self.btn(Act::PickOk, PRIMARY, ON_PRIMARY);
        cv.rrect(lw - 24.0 - 140.0, by, 140.0, 56.0, 28.0, of);
        cv.text(lw - 24.0 - 70.0, by + 28.0, "ОК", 16.0, oi, true, 1);
        cv.hit(lw - 24.0 - 140.0, by, 140.0, 56.0, Act::PickOk);
    }

    fn draw_clock(&mut self, cv: &mut Cv, lw: f32, lh: f32) {
        let now = now_secs();
        let tm = local_tm(now);
        let nav_top = lh - NAV_H;
        cv.text(24.0, 44.0, "Часы", 32.0, TEXT, false, 0);
        // аналоговые ниже заголовка и компактнее, чтобы под местными часами влезли города
        let (cx, cy, r) = (lw / 2.0, 184.0, 94.0);
        cv.circle(cx, cy, r + 10.0, SURF_HI);
        cv.circle_line(cx, cy, r + 10.0, LINE, 1.5);
        for k in 0..60 {
            let a = (k as f32 * 6.0).to_radians();
            let (l, w, c) = if k % 5 == 0 { (10.0, 2.5, TEXT) } else { (4.0, 1.2, MUTED) };
            cv.line(cx + (r - l) * a.sin(), cy - (r - l) * a.cos(), cx + r * a.sin(), cy - r * a.cos(), w, c);
        }
        let hh = (tm.tm_hour % 12) as f32 + tm.tm_min as f32 / 60.0;
        let ha = (hh * 30.0).to_radians();
        let ma = (tm.tm_min as f32 * 6.0).to_radians();
        let sa = (tm.tm_sec as f32 * 6.0).to_radians();
        cv.line(cx, cy, cx + r * 0.54 * ha.sin(), cy - r * 0.54 * ha.cos(), 6.0, TEXT);
        cv.line(cx, cy, cx + r * 0.80 * ma.sin(), cy - r * 0.80 * ma.cos(), 4.0, TEXT);
        cv.line(cx, cy, cx + r * 0.90 * sa.sin(), cy - r * 0.90 * sa.cos(), 2.0, ERROR);
        cv.circle(cx, cy, 5.0, TEXT);
        cv.circle(cx, cy, 2.6, ERROR);
        cv.text(lw / 2.0, 318.0, &format!("{:02}:{:02}", tm.tm_hour, tm.tm_min), 56.0, TEXT, false, 1);
        let date = format!("{}, {} {}", cap(WEEKDAYS_FULL[weekday(&tm) as usize]), tm.tm_mday, MONTHS_GEN[tm.tm_mon as usize % 12]);
        let date = fit_label(cv, &date, lw - 48.0, 16.0, false);
        cv.text(lw / 2.0, 364.0, &date, 16.0, TEXT2, false, 1);
        // местный пояс остаётся
        let zone = unsafe {
            if tm.tm_zone.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned()
            }
        };
        let off = tm.tm_gmtoff / 3600;
        let tzs = format!("Местное время · UTC{:+}{}", off, if zone.is_empty() || zone.starts_with(['+', '-']) { String::new() } else { format!(" ({zone})") });
        let tzs = fit_label(cv, &tzs, lw - 48.0 - 72.0, 15.0, false);
        cv.rrect(24.0, 388.0, lw - 48.0, 52.0, 16.0, SURF);
        cv.icon(24.0 + 28.0, 414.0, "public", 22.0, PRIMARY);
        cv.text(24.0 + 52.0, 414.0, &tzs, 15.0, TEXT, false, 0);
        let nt = fit_label(cv, &self.next_alarm_text(), lw - 48.0 - 72.0, 15.0, false);
        cv.rrect(24.0, 448.0, lw - 48.0, 52.0, 16.0, SURF);
        cv.icon(24.0 + 28.0, 474.0, "alarm", 22.0, PRIMARY);
        cv.text(24.0 + 52.0, 474.0, &nt, 15.0, TEXT, false, 0);
        cv.hit(24.0, 448.0, lw - 48.0, 52.0, Act::Tab(0));
        // мировые часы под местными
        let cities_top = 512.0;
        let row_h = 56.0;
        let cities = world_cities();
        let list_h = cities.len() as f32 * row_h;
        let view = (nav_top - cities_top).max(0.0);
        self.max_scroll = (list_h - view).max(0.0);
        self.scroll = self.scroll.min(self.max_scroll);
        cv.c.push_clip(Rect::new(0.0, cities_top, lw, view));
        cv.clip = Some([0.0, cities_top, lw, view]);
        for (k, city) in cities.iter().enumerate() {
            let y = cities_top + k as f32 * row_h - self.scroll;
            if y + row_h <= cities_top || y >= nav_top {
                continue;
            }
            let (hh, mm) = world_hm(city.offset_min, now);
            let hm = format!("{:02}:{:02}", hh, mm);
            cv.rrect(16.0, y + 2.0, lw - 32.0, 52.0, 16.0, SURF);
            cv.text(lw - 32.0, y + 28.0, &hm, 18.0, TEXT, true, 2);
            let max_w = lw - 32.0 - 24.0 - cv.width(&hm, 18.0, true) - 12.0;
            let name = fit_label(cv, city.name, max_w, 16.0, false);
            cv.text(32.0, y + 28.0, &name, 16.0, TEXT, false, 0);
        }
        cv.c.pop_clip();
        cv.clip = None;
    }

    fn draw_timer(&mut self, cv: &mut Cv, lw: f32, lh: f32) {
        self.max_scroll = 0.0;
        let now = now_ms();
        let running = self.timer.end_ms > 0;
        let paused = !running && self.timer.left_ms > 0;
        let by = lh - NAV_H;
        if running || paused {
            let left = if running { (self.timer.end_ms - now).max(0) } else { self.timer.left_ms };
            let total = (self.timer.total.max(1) as f32) * 1000.0;
            let frac = (left as f32 / total).clamp(0.0, 1.0);
            let (cx, cy, r) = (lw / 2.0, 250.0, 135.0);
            cv.circle_line(cx, cy, r, LINE, 12.0);
            cv.arc(cx, cy, r, 12.0, 0.0, frac.min(0.9995), PRIMARY);
            let ls = (left + 999) / 1000;
            let t = if ls >= 3600 { format!("{}:{:02}:{:02}", ls / 3600, ls % 3600 / 60, ls % 60) } else { format!("{:02}:{:02}", ls / 60, ls % 60) };
            cv.text(cx, cy - 6.0, &t, 54.0, if paused { MUTED } else { TEXT }, false, 1);
            let end_s = if running { local_tm(self.timer.end_ms / 1000) } else { local_tm(now / 1000 + ls) };
            cv.icon(cx - 36.0, cy + 48.0, "alarm", 16.0, TEXT2);
            cv.text(cx - 20.0, cy + 48.0, &format!("{:02}:{:02}", end_s.tm_hour, end_s.tm_min), 14.0, TEXT2, false, 0);
            let yb = 470.0;
            let (pf, pi) = self.btn(Act::TPlus, SURF_HI, PRIMARY);
            cv.rrect(lw / 2.0 - 160.0, yb, 92.0, 56.0, 28.0, pf);
            cv.text(lw / 2.0 - 114.0, yb + 28.0, "+1:00", 16.0, pi, true, 1);
            cv.hit(lw / 2.0 - 160.0, yb, 92.0, 56.0, Act::TPlus);
            let (mf, mi) = self.btn(Act::TStart, PRIMARY, ON_PRIMARY);
            cv.rrect(lw / 2.0 - 40.0, yb - 8.0, 80.0, 72.0, 28.0, mf);
            cv.icon(lw / 2.0, yb + 28.0, if running { "pause" } else { "play_arrow" }, 36.0, mi);
            cv.hit(lw / 2.0 - 40.0, yb - 8.0, 80.0, 72.0, Act::TStart);
            let (rf, ri) = self.btn(Act::TReset, SURF_HIGHEST, PRIMARY);
            cv.circle(lw / 2.0 + 114.0, yb + 28.0, 28.0, rf);
            cv.icon(lw / 2.0 + 114.0, yb + 28.0, "close", 26.0, ri);
            cv.hit(lw / 2.0 + 86.0, yb, 56.0, 56.0, Act::TReset);
        } else {
            cv.text(24.0, 52.0, "Таймер", 32.0, TEXT, false, 0);
            let d = format!("{:0>6}", self.digits);
            let b = d.as_bytes();
            let part = |i: usize| String::from_utf8_lossy(&b[i..i + 2]).into_owned();
            let nz = !self.digits.is_empty();
            let col = if nz { TEXT } else { MUTED };
            // «00ч 00м 00с»
            let mut x = lw / 2.0 - 150.0;
            for (i, u) in ["ч", "м", "с"].iter().enumerate() {
                let n = part(i * 2);
                cv.text(x, 140.0, &n, 56.0, if nz && d[..i * 2 + 2].trim_start_matches('0').len() > 0 { TEXT } else { col }, false, 0);
                let w = cv.width(&n, 56.0, false);
                cv.text(x + w + 2.0, 148.0, u, 20.0, TEXT2, false, 0);
                x += w + 2.0 + cv.width(u, 20.0, false) + 14.0;
            }
            let (kw, kh, gap) = (88.0, 64.0, 12.0);
            let kx0 = (lw - (kw * 3.0 + gap * 2.0)) / 2.0;
            let ky0 = 214.0;
            let labels = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "00", "0", ""];
            for (i, l) in labels.iter().enumerate() {
                let (cx, cy) = (kx0 + (i % 3) as f32 * (kw + gap), ky0 + (i / 3) as f32 * (kh + gap));
                let k = match i {
                    0..=8 => i as u8 + 1,
                    9 => 10,
                    10 => 0,
                    _ => 11,
                };
                let (kf, ki) = self.btn(Act::Key(k), SURF_HI, TEXT);
                cv.rrect(cx, cy, kw, kh, 24.0, kf);
                if i == 11 {
                    cv.icon(cx + kw / 2.0, cy + kh / 2.0, "backspace", 26.0, ki);
                } else {
                    cv.text(cx + kw / 2.0, cy + kh / 2.0, l, 28.0, ki, false, 1);
                }
                cv.hit(cx, cy, kw, kh, Act::Key(k));
            }
            let ok = digits_secs(&self.digits) > 0;
            let (fx, fy) = (lw / 2.0 - 40.0, ky0 + 4.0 * (kh + gap) + 12.0);
            let (bf, bi) = if ok { self.btn(Act::TStart, PRIMARY, ON_PRIMARY) } else { self.btn(Act::TStart, SURF_HI, MUTED) };
            cv.rrect(fx, fy, 80.0, 72.0, 28.0, bf);
            cv.icon(fx + 40.0, fy + 36.0, "play_arrow", 36.0, bi);
            cv.hit(fx, fy, 80.0, 72.0, Act::TStart);
            let _ = by;
        }
    }

    fn draw_sw(&mut self, cv: &mut Cv, lw: f32, lh: f32) {
        cv.text(24.0, 52.0, "Секундомер", 32.0, TEXT, false, 0);
        let el = self.sw_elapsed();
        let (cx, cy, r) = (lw / 2.0, 220.0, 120.0);
        cv.circle_line(cx, cy, r, LINE, 10.0);
        let secs = el.as_secs_f32();
        let frac = (secs % 60.0) / 60.0;
        if self.sw_start.is_some() || secs > 0.0 {
            cv.arc(cx, cy, r, 10.0, 0.0, frac.max(0.002), PRIMARY);
            let a = frac * std::f32::consts::TAU;
            cv.circle(cx + r * a.sin(), cy - r * a.cos(), 9.0, TEXT);
        }
        let ms = el.as_millis() as u64;
        let main = format!("{:02}:{:02}", ms / 60000, ms / 1000 % 60);
        let tenth = format!(".{}", ms / 100 % 10);
        let (w1, w2) = (cv.width(&main, 48.0, false), cv.width(&tenth, 28.0, false));
        let x0 = cx - (w1 + w2) / 2.0;
        cv.text(x0, cy - 4.0, &main, 48.0, TEXT, false, 0);
        cv.text(x0 + w1, cy + 6.0, &tenth, 28.0, TEXT2, false, 0);
        // кнопки
        let yb = 392.0;
        let running = self.sw_start.is_some();
        let has = ms > 0;
        let (c1, c2) = (cx - 110.0, cx + 110.0);
        let (lf, li) = if running { self.btn(Act::SwLap, SURF_HIGHEST, PRIMARY) } else { self.btn(Act::SwLap, SURF_HIGHEST, MUTED) };
        cv.circle(c1, yb + 28.0, 28.0, lf);
        cv.icon(c1, yb + 28.0, "flag", 26.0, li);
        cv.hit(c1 - 28.0, yb, 56.0, 56.0, Act::SwLap);
        let (mf, mi) = self.btn(Act::SwMain, PRIMARY, ON_PRIMARY);
        cv.rrect(cx - 40.0, yb - 8.0, 80.0, 72.0, 28.0, mf);
        cv.icon(cx, yb + 28.0, if running { "pause" } else { "play_arrow" }, 36.0, mi);
        cv.hit(cx - 40.0, yb - 8.0, 80.0, 72.0, Act::SwMain);
        let (rf, ri) = if has { self.btn(Act::SwReset, SURF_HIGHEST, PRIMARY) } else { self.btn(Act::SwReset, SURF_HIGHEST, MUTED) };
        cv.circle(c2, yb + 28.0, 28.0, rf);
        cv.icon(c2, yb + 28.0, "replay", 26.0, ri);
        cv.hit(c2 - 28.0, yb, 56.0, 56.0, Act::SwReset);
        // подписи колонок над кругами: «круг» и «всего»
        let hdr = 480.0;
        let top = 508.0;
        let rh = 52.0;
        let n = self.laps.len();
        let view = lh - NAV_H - top;
        self.max_scroll = (n as f32 * rh - view).max(0.0);
        self.scroll = self.scroll.min(self.max_scroll);
        for k in 0..n {
            let idx = n - 1 - k;
            let y = top + k as f32 * rh - self.scroll;
            if y < top - rh + 4.0 || y > lh - NAV_H {
                continue;
            }
            let tot = self.laps[idx];
            let prev = if idx == 0 { Duration::ZERO } else { self.laps[idx - 1] };
            let lap = tot - prev;
            let f = |d: Duration| {
                let m = d.as_millis() as u64;
                format!("{:02}:{:02}.{:02}", m / 60000, m / 1000 % 60, m / 10 % 100)
            };
            if y >= top - 10.0 {
                cv.line(24.0, y + rh - 1.0, lw - 24.0, y + rh - 1.0, 1.0, LINE);
                cv.text(24.0, y + rh / 2.0, &format!("Круг {}", idx + 1), 16.0, TEXT2, false, 0);
                cv.text(lw / 2.0 + 30.0, y + rh / 2.0, &f(lap), 17.0, TEXT, true, 2);
                cv.text(lw - 24.0, y + rh / 2.0, &f(tot), 15.0, TEXT2, false, 2);
            }
        }
        // подложка над кругами: подписи колонок «круг» и «всего» не уезжают под строки
        cv.rrect(0.0, 464.0, lw, 36.0, 0.0, BG);
        cv.text(lw / 2.0 + 30.0, hdr, "круг", 13.0, TEXT2, true, 2);
        cv.text(lw - 24.0, hdr, "всего", 13.0, TEXT2, true, 2);
    }

    fn draw_ring(&mut self, cv: &mut Cv, lw: f32, lh: f32) {
        let Some(ring) = &self.ring else { return };
        let tm = local_tm(now_secs());
        let is_timer = ring.src == RingSrc::Timer;
        let label = if ring.label.is_empty() { if is_timer { "Таймер".to_string() } else { "Будильник".to_string() } } else { ring.label.clone() };
        let (snooze_min, snooze_label) = (ring.snooze_min, if is_timer { "+1 мин".to_string() } else { "Отложить".to_string() });
        // светлая карточка по центру, фон вокруг уже BG
        let (mx, top, bot) = (16.0, 28.0, 20.0);
        cv.rrect(mx, top, lw - mx * 2.0, lh - top - bot, 28.0, SURF);
        cv.rrect_line(mx, top, lw - mx * 2.0, lh - top - bot, 28.0, LINE, 1.0);
        cv.icon(lw / 2.0, 120.0, if is_timer { "hourglass_empty" } else { "alarm" }, 44.0, PRIMARY);
        cv.text(lw / 2.0, 176.0, &label, 22.0, TEXT2, true, 1);
        let t = if is_timer { "00:00".to_string() } else { format!("{:02}:{:02}", tm.tm_hour, tm.tm_min) };
        cv.text(lw / 2.0, 270.0, &t, 100.0, TEXT, false, 1);
        let date = format!("{}, {} {}", cap(WEEKDAYS_FULL[weekday(&tm) as usize]), tm.tm_mday, MONTHS_GEN[tm.tm_mon as usize % 12]);
        cv.text(lw / 2.0, 350.0, &date, 18.0, TEXT2, false, 1);
        // дорожка свайпа — положение и порог как раньше
        let (tw, th) = (320.0, 88.0);
        let tx = (lw - tw) / 2.0;
        let ty = lh * 0.52;
        cv.rrect(tx, ty, tw, th, th / 2.0, LINE);
        cv.icon(tx + 44.0, ty + th / 2.0, "snooze", 30.0, TEXT2);
        cv.icon(tx + tw - 44.0, ty + th / 2.0, if is_timer { "close" } else { "alarm_off" }, 30.0, TEXT2);
        let hx = lw / 2.0 + self.ring_dx;
        let (near, hink) = if self.ring_dx.abs() > 80.0 {
            if self.ring_dx < 0.0 { (SEC_CONT, ON_SEC_CONT) } else { (ERROR, ON_PRIMARY) }
        } else {
            (PRIMARY, ON_PRIMARY)
        };
        cv.circle(hx, ty + th / 2.0, 36.0, near);
        cv.icon(hx, ty + th / 2.0, if is_timer { "hourglass_empty" } else { "alarm" }, 34.0, hink);
        cv.hit(hx - 44.0, ty, 88.0, th, Act::RingHandle);
        cv.text(lw / 2.0, ty + th + 28.0, "Проведите в сторону", 13.0, MUTED, false, 1);
        // большие кнопки
        let bw = (lw - 48.0 - 16.0) / 2.0;
        let bh = 88.0;
        let by = lh - 48.0 - bh;
        let (sf, si) = self.btn(Act::RingSnooze, SURF_HI, PRIMARY);
        cv.rrect(24.0, by, bw, bh, 44.0, sf);
        cv.rrect_line(24.0, by, bw, bh, 44.0, LINE, 1.0);
        let long = format!("{snooze_label} · {snooze_min} мин");
        let sl = if is_timer {
            snooze_label
        } else if cv.width(&long, 18.0, true) > bw - 24.0 {
            snooze_label_short(snooze_min)
        } else {
            long
        };
        cv.text(24.0 + bw / 2.0, by + bh / 2.0, &sl, 18.0, si, true, 1);
        cv.hit(24.0, by, bw, bh, Act::RingSnooze);
        let (tf, ti) = self.btn(Act::RingStop, ERROR, ON_PRIMARY);
        cv.rrect(24.0 + bw + 16.0, by, bw, bh, 44.0, tf);
        cv.text(24.0 + bw + 16.0 + bw / 2.0, by + bh / 2.0, "Стоп", 22.0, ti, true, 1);
        cv.hit(24.0 + bw + 16.0, by, bw, bh, Act::RingStop);
    }
}

/// Короткая подпись звонка сохраняет число минут, не обрезается до «Отложить».
fn snooze_label_short(min: u32) -> String {
    format!("{min} мин")
}

fn polar(cx: f32, cy: f32, rad: f32, deg: f32) -> (f32, f32) {
    let a = deg.to_radians();
    (cx + rad * a.sin(), cy - rad * a.cos())
}

/// Если пузырь накрывает подпись, сдвинуть её по радиусу наружу.
fn nudge_radius(base: f32, ang: f32, sel: f32, bubble_r: f32, text_half: f32) -> f32 {
    let mut d = (ang - sel).abs() % 360.0;
    if d > 180.0 {
        d = 360.0 - d;
    }
    let need = bubble_r + text_half + 4.0;
    let chord = 2.0 * base * (d.to_radians() * 0.5).sin();
    if chord >= need {
        return base;
    }
    let c = d.to_radians().cos();
    let disc = base * base * (c * c - 1.0) + need * need;
    if disc <= 0.0 {
        return base + need;
    }
    base * c + disc.sqrt() + 2.0
}

/// Не режем слово пополам без многоточия: сначала по словам, иначе символы и «…».
fn fit_label(cv: &mut Cv, text: &str, max_w: f32, dp: f32, med: bool) -> String {
    if text.is_empty() {
        return String::new();
    }
    if max_w <= 8.0 {
        return "…".into();
    }
    if cv.width(text, dp, med) <= max_w {
        return text.to_string();
    }
    let ell = "…";
    let mut kept: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        let trial = if kept.is_empty() { format!("{word}{ell}") } else { format!("{} {word}{ell}", kept.join(" ")) };
        if cv.width(&trial, dp, med) <= max_w {
            kept.push(word);
        } else {
            break;
        }
    }
    if !kept.is_empty() && kept.join(" ") != text {
        return format!("{}{ell}", kept.join(" "));
    }
    let mut acc = String::new();
    for ch in text.chars() {
        let trial = format!("{acc}{ch}{ell}");
        if cv.width(&trial, dp, med) > max_w {
            break;
        }
        acc.push(ch);
    }
    if acc.is_empty() { ell.into() } else { format!("{acc}{ell}") }
}
fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}
pub fn digits_secs(d: &str) -> u32 {
    let p = format!("{:0>6}", d);
    let n = |i: usize| p[i..i + 2].parse::<u32>().unwrap_or(0);
    n(0) * 3600 + n(2) * 60 + n(4)
}
pub fn digits_of(total: u32) -> String {
    let s = format!("{:02}{:02}{:02}", total / 3600, total % 3600 / 60, total % 60);
    s.trim_start_matches('0').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn digits() {
        assert_eq!(digits_secs("130"), 90);
        assert_eq!(digits_secs("10000"), 3600);
        assert_eq!(digits_of(90), "130");
        assert_eq!(digits_of(0), "");
    }
    #[test]
    fn pretty_and_short_snooze_keep_russian() {
        assert_eq!(pretty("bell"), "Колокол");
        assert_eq!(pretty("alarm-clock-elapsed"), "Будильник");
        assert_eq!(pretty("phone"), "Телефон");
        assert_eq!(pretty("message"), "Сообщение");
        assert_eq!(pretty("complete"), "Готово");
        assert_ne!(pretty("bell"), "Bell");
        let other = pretty("something-else");
        assert!(other.chars().next().unwrap().is_uppercase());
        assert!(!other.to_lowercase().contains("something"));
        assert_eq!(snooze_label_short(10), "10 мин");
        assert_ne!(snooze_label_short(10), "Отложить");
    }
    #[test]
    fn minute_42_pushes_neighbors_out() {
        let base = 118.0;
        let r40 = nudge_radius(base, 40.0 * 6.0, 42.0 * 6.0, 24.0, 12.0);
        let r45 = nudge_radius(base, 45.0 * 6.0, 42.0 * 6.0, 24.0, 12.0);
        let r35 = nudge_radius(base, 35.0 * 6.0, 42.0 * 6.0, 24.0, 12.0);
        assert!(r40 > base + 8.0, "{r40}");
        assert!(r45 >= base, "{r45}");
        assert!((r35 - base).abs() < 0.1, "{r35}");
    }
    #[test]
    fn snooze_cycle_rename_and_scroll() {
        let mut u = Ui::new(false);
        assert_eq!(u.sounds[1].1, "Колокол");
        assert!(!u.sounds.iter().any(|(_, n)| n == "Bell"));
        u.alarms = vec![Alarm::new(1, 7, 30)];
        assert!(u.alarms[0].vibrate);
        assert_eq!(u.alarms[0].snooze_min, 10);
        u.tap(Act::Snooze(0));
        assert_eq!(u.alarms[0].snooze_min, 15);
        u.tap(Act::Snooze(0));
        assert_eq!(u.alarms[0].snooze_min, 30);
        u.tap(Act::Snooze(0));
        assert_eq!(u.alarms[0].snooze_min, 5);
        u.tap(Act::Snooze(0));
        assert_eq!(u.alarms[0].snooze_min, 10);
        u.tap(Act::Vibrate(0));
        assert!(!u.alarms[0].vibrate);
        u.tap(Act::Rename(0));
        assert!(u.wants_keyboard());
        assert!(u.type_char('А'));
        assert!(u.type_backspace());
        assert!(u.type_enter());
        assert!(!u.wants_keyboard());
        assert!(u.alarms[0].label.is_empty());
        assert_eq!((u.alarms[0].hour, u.alarms[0].minute), (7, 30));
        u.max_scroll = 100.0;
        u.tab = Tab::Alarm;
        assert!(u.scroll_list(40.0));
        assert_eq!(u.scroll, 40.0);
        assert!(!u.scroll_list(0.0));
        u.tab = Tab::Timer;
        assert!(!u.scroll_list(10.0));
    }
}

// ---------- вспомогательное для кадров на ПК ----------
impl Ui {
    pub fn test_edit(&mut self, minutes: bool) {
        self.edit = Some(Edit { idx: Some(0), alarm: Alarm::new(9, 7, 42), minutes });
    }
    pub fn test_timer_run(&mut self) {
        self.tab = Tab::Timer;
        self.timer = TimerFile { total: 600, end_ms: now_ms() + 372_000, left_ms: 0 };
    }
    pub fn test_sw_run(&mut self) {
        self.tab = Tab::Stopwatch;
        self.sw_acc = Duration::from_millis(83_400);
        self.sw_start = Some(std::time::Instant::now());
        self.laps = vec![Duration::from_millis(21_340), Duration::from_millis(47_810), Duration::from_millis(70_020)];
    }
}
