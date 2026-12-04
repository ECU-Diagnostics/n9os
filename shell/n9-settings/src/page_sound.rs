//! Раздел «Звук»: медиа, рингтон в toml, уведомления, будильник, вывод.
//! Вибрация — ключ `vibrate` в том же toml, без sysfs мотора.
//! Вид — виджеты и тема. Хром красит виджет через `theme::live`. Кружки — константы, не `live()`.
//! Фон не заливаем сами.
use crate::audio::{self, AudioSink, Ringtone, SoundConfig, SoundExtra};
use crate::nav::Effect;
use crate::theme;
use crate::widgets::{slider_value_from_x, BtnKind, Canvas, Row};
use std::path::Path;

/// Material Icons Round из n9-gfx (Apache-2.0).
const ICON_NOTIFY: char = '\u{e7f4}';
const ICON_ALARM: char = '\u{e855}';
const ICON_VIBRATE: char = '\u{e62d}';
const ICON_SPEAKER: char = '\u{e32d}';
const NO_TONE: &str = "Мелодия не выбрана";
const NO_SINKS: &str = "Устройств вывода нет";

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    Ringtone,
    Output,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drag {
    None,
    Media,
    Ring,
    Notify,
    Alarm,
}

#[derive(Clone, Copy)]
enum ZoneKind {
    Media,
    Ring,
    Notify,
    Alarm,
    Mute,
    Vibrate,
    OpenTones,
    OpenOutput,
    Pick(usize),
    PickSink(usize),
    Preview,
}

struct Zone {
    y0: f32,
    y1: f32,
    kind: ZoneKind,
}

pub struct SoundPage {
    cfg: SoundConfig,
    extra: SoundExtra,
    tones: Vec<Ringtone>,
    sinks: Vec<AudioSink>,
    view: View,
    drag: Drag,
    vw: f32,
    live: bool,
    /// Кадр без устройств: не подставлять «Динамик» и `@DEFAULT_AUDIO_SINK@`.
    no_outputs: bool,
    status: String,
    zones: Vec<Zone>,
}

impl SoundPage {
    pub fn demo() -> Self {
        Self {
            cfg: SoundConfig {
                media: 0.40,
                ring: 0.70,
                muted: false,
                ringtone: "/usr/share/sounds/freedesktop/stereo/phone-incoming-call.oga".into(),
            },
            extra: SoundExtra { notify: 0.50, alarm: 0.60, vibrate: true, sink: "Динамик".into() },
            tones: demo_tones(),
            sinks: demo_sinks(),
            view: View::Main,
            drag: Drag::None,
            vw: 393.0,
            live: false,
            no_outputs: false,
            status: String::new(),
            zones: Vec::new(),
        }
    }

    pub fn live() -> Self {
        let mut page = Self::demo();
        page.live = true;
        let (cfg, extra) = audio::load();
        page.cfg = cfg;
        page.extra = extra;
        if page.extra.sink.is_empty() {
            page.extra.sink = "Динамик".into();
        }
        page.tones = audio::list_ringtones();
        ensure_saved(&page.cfg, &mut page.tones);
        page.sinks.clear();
        if crate::nav::mutations_allowed() {
            if let Ok(list) = audio::query_sinks() {
                page.sinks = list;
            }
        } else {
            page.sinks = demo_sinks();
        }
        page
    }

    pub fn show(&mut self, view: &str) {
        self.drag = Drag::None;
        self.zones.clear();
        self.status.clear();
        match view {
            "ringtone" => {
                self.view = View::Ringtone;
                // Кадр «пусто» чистит список. Обычная страница мелодий снова демо, не «Нет мелодий».
                if !self.live && self.tones.is_empty() {
                    self.tones = demo_tones();
                    if self.cfg.ringtone.is_empty() {
                        self.cfg.ringtone = "/usr/share/sounds/freedesktop/stereo/phone-incoming-call.oga".into();
                    }
                }
            }
            "output" => {
                self.view = View::Output;
                if !self.live {
                    self.no_outputs = false;
                    self.sinks = demo_sinks();
                    if self.extra.sink.is_empty() {
                        self.extra.sink = "Динамик".into();
                    }
                } else {
                    self.reload_sinks();
                }
            }
            "long" => {
                self.view = View::Main;
                self.apply_long();
            }
            "empty" => {
                self.view = View::Main;
                self.apply_empty();
            }
            "output-empty" => {
                self.view = View::Output;
                self.apply_output_empty();
            }
            _ => self.view = View::Main,
        }
    }

    pub fn title(&self) -> String {
        match self.view {
            View::Main => "Звук".into(),
            View::Ringtone => "Мелодия звонка".into(),
            View::Output => "Устройство вывода".into(),
        }
    }

    pub fn on_back(&mut self) -> bool {
        if self.view == View::Main {
            return false;
        }
        self.view = View::Main;
        self.drag = Drag::None;
        self.zones.clear();
        true
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        self.vw = c.vw;
        match self.view {
            View::Main => self.draw_main(c),
            View::Ringtone => self.draw_ringtones(c),
            View::Output => self.draw_output(c),
        }
    }

    pub fn on_press(&mut self, x: f32, content_y: f32) -> bool {
        if self.view != View::Main {
            return false;
        }
        let drag = match self.hit(content_y) {
            Some(ZoneKind::Media) => Drag::Media,
            Some(ZoneKind::Ring) => Drag::Ring,
            Some(ZoneKind::Notify) => Drag::Notify,
            Some(ZoneKind::Alarm) => Drag::Alarm,
            _ => return false,
        };
        self.drag = drag;
        self.set_slider(x);
        true
    }

    pub fn on_drag(&mut self, x: f32, _content_y: f32) {
        if self.drag != Drag::None {
            self.set_slider(x);
        }
    }

    pub fn on_release(&mut self) {
        let drag = self.drag;
        self.drag = Drag::None;
        if drag == Drag::None || !crate::nav::mutations_allowed() {
            return;
        }
        if !self.store() {
            return;
        }
        let result = match drag {
            Drag::Media => self.apply_media_now(),
            Drag::Ring => audio::apply_role_volume("alert", self.cfg.ring, &self.sinks),
            Drag::Notify => audio::apply_role_volume("notification", self.extra.notify, &self.sinks),
            Drag::Alarm => audio::apply_role_volume("alarm", self.extra.alarm, &self.sinks),
            Drag::None => Ok(()),
        };
        self.note(result);
    }

    pub fn on_tap(&mut self, _x: f32, content_y: f32) -> Effect {
        match self.hit(content_y) {
            Some(ZoneKind::Mute) => {
                self.cfg.muted = !self.cfg.muted;
                if self.store() && crate::nav::mutations_allowed() {
                    self.note(self.apply_media_now());
                }
            }
            Some(ZoneKind::Vibrate) => {
                // Только ключ toml. Мотор и sysfs не трогаем.
                self.extra.vibrate = !self.extra.vibrate;
                let _ = self.store();
            }
            Some(ZoneKind::OpenTones) => self.show("ringtone"),
            Some(ZoneKind::OpenOutput) => self.show("output"),
            Some(ZoneKind::Pick(i)) => {
                if let Some(path) = self.tones.get(i).map(|t| {
                    if t.path.is_empty() { t.name.clone() } else { t.path.clone() }
                }) {
                    self.cfg.ringtone = path;
                    self.status.clear();
                    let _ = self.store();
                }
            }
            Some(ZoneKind::PickSink(i)) => self.pick_sink(i),
            Some(ZoneKind::Preview) => self.preview(),
            _ => {}
        }
        Effect::None
    }

    pub fn wants_keyboard(&self) -> bool {
        false
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, _: &str) {}

    pub fn preedit_text(&mut self, _: &str) {}

    pub fn delete_surrounding(&mut self, _: usize, _: usize) {}

    pub fn summary(&self) -> String {
        let pct = (self.cfg.media.clamp(0.0, 1.0) * 100.0).round() as i32;
        if self.cfg.muted {
            format!("{pct}%, без звука")
        } else {
            format!("{pct}%")
        }
    }

    pub fn refresh(&mut self) {
        if !self.live || self.drag != Drag::None {
            return;
        }
        let (fresh, extra) = audio::load();
        self.cfg.media = fresh.media;
        self.cfg.ring = fresh.ring;
        self.cfg.muted = fresh.muted;
        self.extra.notify = extra.notify;
        self.extra.alarm = extra.alarm;
        self.extra.vibrate = extra.vibrate;
        if !extra.sink.is_empty() {
            self.extra.sink = extra.sink;
        }
        if !fresh.ringtone.is_empty() && fresh.ringtone != self.cfg.ringtone {
            self.cfg.ringtone = fresh.ringtone;
            ensure_saved(&self.cfg, &mut self.tones);
        }
    }

    fn draw_main(&mut self, c: &mut Canvas) -> f32 {
        let media = self.cfg.media;
        let ring = self.cfg.ring;
        let notify = self.extra.notify;
        let alarm = self.extra.alarm;
        let muted = self.cfg.muted;
        let vibrate = self.extra.vibrate;
        let name = self.current_name();
        let output = self.output_label();
        let status = self.status.clone();
        let mute_sub = if muted { "Включено" } else { "Выключено" };
        let vib_sub = if vibrate { "Включено" } else { "Выключено" };
        let mut zones = Vec::new();
        let mut y = 0.0;
        y = push_slider(c, &mut zones, y, theme::VOLUME, "Медиа", media, ZoneKind::Media);
        y = push_slider(c, &mut zones, y, theme::RING, "Звонок", ring, ZoneKind::Ring);
        y = push_slider(c, &mut zones, y, ICON_NOTIFY, "Уведомления", notify, ZoneKind::Notify);
        y = push_slider(c, &mut zones, y, ICON_ALARM, "Будильник", alarm, ZoneKind::Alarm);
        y = push_toggle(c, &mut zones, y, theme::VOLUME_OFF, "Без звука", mute_sub, muted, ZoneKind::Mute);
        y = push_toggle(c, &mut zones, y, ICON_VIBRATE, "Вибрация", vib_sub, vibrate, ZoneKind::Vibrate);
        let tone = Row {
            icon_bg: theme::PURPLE,
            glyph: theme::MUSIC,
            title: "Мелодия звонка",
            subtitle: Some(name.as_str()),
            trailing: None,
            chevron: true,
        };
        let y0 = y;
        y += c.row(y, &tone);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::OpenTones });
        let out = Row {
            icon_bg: theme::PURPLE,
            glyph: ICON_SPEAKER,
            title: "Устройство вывода",
            subtitle: Some(output.as_str()),
            trailing: None,
            chevron: true,
        };
        let y0 = y;
        y += c.row(y, &out);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::OpenOutput });
        if !status.is_empty() {
            y += c.paragraph(y, &status);
        }
        self.zones = zones;
        y
    }

    fn draw_ringtones(&mut self, c: &mut Canvas) -> f32 {
        let n = self.tones.len();
        let mut picked = Vec::with_capacity(n);
        for i in 0..n {
            let sel = self.tone_selected(i);
            picked.push((self.tones[i].name.clone(), sel));
        }
        let status = self.status.clone();
        let mut zones = Vec::new();
        let mut y = 0.0;
        if picked.is_empty() {
            let row = Row {
                icon_bg: theme::GREY,
                glyph: '\0',
                title: "Нет мелодий",
                subtitle: None,
                trailing: None,
                chevron: false,
            };
            y += c.row(y, &row);
        }
        for (i, (name, sel)) in picked.iter().enumerate() {
            let mark = if *sel { Some("✓") } else { None };
            let row = Row {
                icon_bg: theme::PURPLE,
                glyph: theme::MUSIC,
                title: name.as_str(),
                subtitle: None,
                trailing: mark,
                chevron: false,
            };
            let y0 = y;
            y += c.row(y, &row);
            zones.push(Zone { y0, y1: y, kind: ZoneKind::Pick(i) });
        }
        let y0 = y;
        y += c.button(y, "Прослушать", BtnKind::Secondary);
        zones.push(Zone { y0, y1: y, kind: ZoneKind::Preview });
        if !status.is_empty() {
            y += c.paragraph(y, &status);
        }
        self.zones = zones;
        y
    }

    fn draw_output(&mut self, c: &mut Canvas) -> f32 {
        let mut rows = Vec::new();
        for (i, s) in self.sinks.iter().enumerate() {
            if sink_placeholder(s) {
                continue;
            }
            let forbidden = audio::sink_is_call_route(&s.name) || audio::sink_is_call_route(&s.id);
            let selected = self.sink_selected(s);
            let sub = if forbidden {
                Some("Маршрут звонка")
            } else if s.is_default {
                Some("По умолчанию")
            } else {
                None
            };
            rows.push((i, s.name.clone(), sub, selected));
        }
        let status = self.status.clone();
        let mut zones = Vec::new();
        let mut y = 0.0;
        if rows.is_empty() {
            y += c.empty(y, NO_SINKS);
        }
        for (i, name, sub, selected) in &rows {
            let mark = if *selected { Some("✓") } else { None };
            let row = Row {
                icon_bg: theme::PURPLE,
                glyph: ICON_SPEAKER,
                title: name.as_str(),
                subtitle: *sub,
                trailing: mark,
                chevron: false,
            };
            let y0 = y;
            y += c.row(y, &row);
            zones.push(Zone { y0, y1: y, kind: ZoneKind::PickSink(*i) });
        }
        if !status.is_empty() {
            y += c.paragraph(y, &status);
        }
        self.zones = zones;
        y
    }

    fn set_slider(&mut self, x: f32) {
        let v = slider_value_from_x(x, self.vw).clamp(0.0, 1.0);
        match self.drag {
            Drag::Media => self.cfg.media = v,
            Drag::Ring => self.cfg.ring = v,
            Drag::Notify => self.extra.notify = v,
            Drag::Alarm => self.extra.alarm = v,
            Drag::None => {}
        }
    }

    fn preview(&mut self) {
        if !crate::nav::mutations_allowed() {
            self.status = "Демо: проигрывание выключено".into();
            return;
        }
        let path = self.preview_path();
        self.status = match audio::preview_ringtone(&path) {
            Ok(()) => "Воспроизведение".into(),
            Err(e) => e,
        };
    }

    fn pick_sink(&mut self, i: usize) {
        let Some(sink) = self.sinks.get(i).cloned() else { return };
        if audio::sink_is_call_route(&sink.name) || audio::sink_is_call_route(&sink.id) {
            self.status = audio::CALL_ROUTE_MSG.into();
            return;
        }
        self.extra.sink = sink.name.clone();
        self.status.clear();
        for s in &mut self.sinks {
            s.is_default = s.id == sink.id;
        }
        if !self.store() || !crate::nav::mutations_allowed() {
            return;
        }
        if let Err(e) = audio::set_default_sink(&sink.id, &sink.name) {
            self.status = e;
            return;
        }
        self.note(audio::apply_media_on(&sink.id, self.cfg.media, self.cfg.muted));
    }

    fn apply_media_now(&self) -> Result<(), String> {
        let target = audio::media_target(&self.extra.sink, &self.sinks)?;
        audio::apply_media_on(&target, self.cfg.media, self.cfg.muted)
    }

    fn store(&mut self) -> bool {
        if !crate::nav::mutations_allowed() {
            return true;
        }
        match audio::save(&self.cfg, &self.extra) {
            Ok(()) => true,
            Err(e) => {
                self.status = e;
                false
            }
        }
    }

    fn note(&mut self, result: Result<(), String>) {
        self.status = match result {
            Ok(()) => String::new(),
            Err(e) => e,
        };
    }

    fn reload_sinks(&mut self) {
        if !self.live || !crate::nav::mutations_allowed() {
            return;
        }
        match audio::query_sinks() {
            Ok(list) => self.sinks = list,
            Err(_) => self.sinks.clear(),
        }
    }

    fn preview_path(&self) -> String {
        if let Some(i) = self.selected_index() {
            return self.tones[i].path.clone();
        }
        self.cfg.ringtone.clone()
    }

    fn current_name(&self) -> String {
        if let Some(i) = self.selected_index() {
            return self.tones[i].name.clone();
        }
        if self.cfg.ringtone.is_empty() {
            return NO_TONE.into();
        }
        Path::new(&self.cfg.ringtone)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("По умолчанию")
            .to_string()
    }

    fn output_label(&self) -> String {
        if let Some(s) = self.sinks.iter().find(|s| !sink_placeholder(s) && self.sink_selected(s)) {
            if !s.name.is_empty() {
                return s.name.clone();
            }
        }
        if self.no_outputs && self.sinks.iter().all(sink_placeholder) {
            return NO_SINKS.into();
        }
        if self.extra.sink.is_empty() {
            "Динамик".into()
        } else {
            self.extra.sink.clone()
        }
    }

    fn sink_selected(&self, s: &AudioSink) -> bool {
        let want = self.extra.sink.trim();
        if want.is_empty() {
            return s.is_default;
        }
        if want == "Динамик" {
            return s.is_default || s.name == "Динамик";
        }
        s.name == want || s.id == want
    }

    fn selected_index(&self) -> Option<usize> {
        self.tones.iter().position(|t| self.same_tone(t))
    }

    fn tone_selected(&self, i: usize) -> bool {
        self.tones.get(i).is_some_and(|t| self.same_tone(t))
    }

    fn same_tone(&self, t: &Ringtone) -> bool {
        !self.cfg.ringtone.is_empty() && (self.cfg.ringtone == t.path || self.cfg.ringtone == t.name)
    }

    fn hit(&self, y: f32) -> Option<ZoneKind> {
        self.zones.iter().find(|z| y >= z.y0 && y < z.y1).map(|z| z.kind)
    }
}

fn push_slider(c: &mut Canvas, zones: &mut Vec<Zone>, y: f32, glyph: char, title: &str, value: f32, kind: ZoneKind) -> f32 {
    let row = Row {
        icon_bg: theme::PURPLE,
        glyph,
        title,
        subtitle: None,
        trailing: None,
        chevron: false,
    };
    let y1 = y + c.slider(y, &row, value.clamp(0.0, 1.0));
    zones.push(Zone { y0: y, y1, kind });
    y1
}

fn push_toggle(
    c: &mut Canvas,
    zones: &mut Vec<Zone>,
    y: f32,
    glyph: char,
    title: &str,
    sub: &str,
    on: bool,
    kind: ZoneKind,
) -> f32 {
    let row = Row {
        icon_bg: theme::PURPLE,
        glyph,
        title,
        subtitle: Some(sub),
        trailing: None,
        chevron: false,
    };
    let y1 = y + c.toggle(y, &row, on);
    zones.push(Zone { y0: y, y1, kind });
    y1
}

impl SoundPage {
    fn apply_long(&mut self) {
        let tone = long_tone_name();
        let sink = long_output_name();
        self.cfg.ringtone = tone.to_string();
        self.tones = vec![Ringtone { name: tone.to_string(), path: tone.to_string() }];
        self.extra.sink = sink.to_string();
        self.sinks = vec![AudioSink { id: "48".into(), name: sink.to_string(), is_default: true }];
        self.no_outputs = false;
    }

    fn apply_empty(&mut self) {
        self.cfg.media = 0.0;
        self.cfg.ring = 0.0;
        self.extra.notify = 0.0;
        self.extra.alarm = 0.0;
        self.cfg.ringtone.clear();
        self.tones.clear();
        self.sinks.clear();
        self.extra.sink.clear();
        self.no_outputs = true;
    }

    fn apply_output_empty(&mut self) {
        // Не подставляем @DEFAULT_AUDIO_SINK@ единственной строкой.
        self.sinks.clear();
        self.no_outputs = true;
    }
}

fn long_tone_name() -> &'static str {
    "Очень длинное название мелодии звонка, которое не помещается в строку списка настроек звука"
}

fn long_output_name() -> &'static str {
    "Встроенный динамик телефона с очень длинным именем устройства вывода звука в настройках"
}

fn sink_placeholder(s: &AudioSink) -> bool {
    s.id == "@DEFAULT_AUDIO_SINK@"
        || s.name == "@DEFAULT_AUDIO_SINK@"
        || s.id == "@DEFAULT_SINK@"
        || s.name == "@DEFAULT_SINK@"
}

fn visible_output_names(sinks: &[AudioSink]) -> Vec<&str> {
    sinks.iter().filter(|s| !sink_placeholder(s)).map(|s| s.name.as_str()).collect()
}

fn demo_tones() -> Vec<Ringtone> {
    vec![
        Ringtone {
            name: "По умолчанию".into(),
            path: "/usr/share/sounds/freedesktop/stereo/phone-incoming-call.oga".into(),
        },
        Ringtone { name: "Классическая".into(), path: "/usr/share/sounds/n9/classic.oga".into() },
        Ringtone { name: "Тихая".into(), path: "/usr/share/sounds/n9/quiet.oga".into() },
    ]
}

fn demo_sinks() -> Vec<AudioSink> {
    vec![AudioSink { id: "48".into(), name: "Динамик".into(), is_default: true }]
}

fn ensure_saved(cfg: &SoundConfig, tones: &mut Vec<Ringtone>) {
    if cfg.ringtone.is_empty() {
        return;
    }
    if tones.iter().any(|t| t.path == cfg.ringtone || t.name == cfg.ringtone) {
        return;
    }
    let name = Path::new(&cfg.ringtone)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Мелодия")
        .to_string();
    tones.push(Ringtone { name, path: cfg.ringtone.clone() });
    tones.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_views_summary_secret() {
        let mut p = SoundPage::demo();
        assert!(!p.keyboard_secret());
        assert!(!p.wants_keyboard());
        assert_eq!(p.summary(), "40%");
        assert!((p.cfg.ring - 0.70).abs() < 0.001);
        assert!((p.extra.notify - 0.50).abs() < 0.001);
        assert!((p.extra.alarm - 0.60).abs() < 0.001);
        assert!(p.extra.vibrate);
        assert!(!p.cfg.muted);
        assert_eq!(p.extra.sink, "Динамик");
        assert!(!p.cfg.ringtone.is_empty());
        assert!(!p.on_back());
        p.show("ringtone");
        assert_eq!(p.title(), "Мелодия звонка");
        assert!(p.on_back());
        assert_eq!(p.title(), "Звук");
        p.show("output");
        assert_eq!(p.title(), "Устройство вывода");
        assert!(p.on_back());
        p.show("no-such");
        assert_eq!(p.title(), "Звук");
        p.cfg.muted = true;
        assert_eq!(p.summary(), "40%, без звука");
    }

    #[test]
    fn main_demo_is_not_zeroed() {
        let mut p = SoundPage::demo();
        let prev = p.cfg.ringtone.clone();
        p.show("main");
        assert!((p.cfg.media - 0.40).abs() < 0.001);
        assert!((p.cfg.ring - 0.70).abs() < 0.001);
        assert!((p.extra.notify - 0.50).abs() < 0.001);
        assert!((p.extra.alarm - 0.60).abs() < 0.001);
        assert_eq!(p.cfg.ringtone, prev);
        assert_eq!(p.current_name(), "По умолчанию");
        assert!(p.extra.vibrate);
        assert_eq!(p.extra.sink, "Динамик");
    }

    #[test]
    fn empty_drops_previous_ringtone() {
        let mut p = SoundPage::demo();
        let prev = p.cfg.ringtone.clone();
        assert!(prev.contains("phone-incoming-call"));
        p.show("empty");
        assert_eq!(p.cfg.media, 0.0);
        assert_eq!(p.cfg.ring, 0.0);
        assert_eq!(p.extra.notify, 0.0);
        assert_eq!(p.extra.alarm, 0.0);
        assert!(p.extra.vibrate);
        assert!(p.cfg.ringtone.is_empty());
        assert_eq!(p.current_name(), "Мелодия не выбрана");
        assert_eq!(p.output_label(), "Устройств вывода нет");
        assert!(p.sinks.is_empty());
        assert!(p.tones.is_empty());
        let blob = format!("{}|{}|{}", p.cfg.ringtone, p.current_name(), p.output_label());
        assert!(!blob.contains("phone-incoming-call"));
        assert!(!blob.contains(&prev));
        assert!(!blob.to_lowercase().contains("недоступно"));
        assert!(!blob.contains("@DEFAULT_AUDIO_SINK@"));
    }

    #[test]
    fn long_stores_names_at_least_70() {
        let mut p = SoundPage::demo();
        p.show("long");
        let tone = p.current_name();
        let sink = p.output_label();
        assert!(tone.chars().count() >= 70, "{}", tone.chars().count());
        assert!(sink.chars().count() >= 70, "{}", sink.chars().count());
        assert!(tone.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я')));
        assert!(sink.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я')));
        assert!(!tone.contains('…'));
        assert!(!sink.contains('…'));
        assert!((p.cfg.media - 0.40).abs() < 0.001);
        assert!((p.cfg.ring - 0.70).abs() < 0.001);
        assert!((p.extra.notify - 0.50).abs() < 0.001);
        assert!((p.extra.alarm - 0.60).abs() < 0.001);
        assert_eq!(p.title(), "Звук");
    }

    #[test]
    fn ringtone_and_output_follow_empty() {
        let mut p = SoundPage::demo();
        p.show("empty");
        p.show("ringtone");
        assert!(p.tones.iter().any(|t| t.name == "По умолчанию"));
        assert!(p.cfg.ringtone.contains("phone-incoming-call"));
        p.show("empty");
        p.show("output");
        assert_eq!(p.output_label(), "Динамик");
        assert!(p.sinks.iter().any(|s| s.name == "Динамик"));
        p.show("output-empty");
        assert!(p.sinks.is_empty());
        assert_eq!(p.output_label(), "Устройств вывода нет");
    }

    #[test]
    fn output_empty_has_no_default_sink_row() {
        let mut p = SoundPage::demo();
        p.show("output-empty");
        assert_eq!(p.title(), "Устройство вывода");
        assert!(p.sinks.is_empty());
        assert!(visible_output_names(&p.sinks).is_empty());
        assert_eq!(p.output_label(), "Устройств вывода нет");
        let only = vec![AudioSink {
            id: "@DEFAULT_AUDIO_SINK@".into(),
            name: "@DEFAULT_AUDIO_SINK@".into(),
            is_default: true,
        }];
        assert!(visible_output_names(&only).is_empty());
    }

    #[test]
    fn call_or_voice_sink_is_not_selected() {
        let mut p = SoundPage::demo();
        p.sinks = vec![
            AudioSink { id: "48".into(), name: "Динамик".into(), is_default: true },
            AudioSink { id: "62".into(), name: "voice-call".into(), is_default: false },
        ];
        p.pick_sink(1);
        assert_eq!(p.extra.sink, "Динамик");
        assert_eq!(p.status, audio::CALL_ROUTE_MSG);
        assert!(audio::sink_is_call_route("voice-call"));
        assert!(audio::sink_is_call_route("Call"));
        assert!(audio::media_target("voice-call", &p.sinks).is_err());
        assert!(!audio::sink_is_call_route("Динамик"));
    }
}
