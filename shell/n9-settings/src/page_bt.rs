//! Страница Bluetooth: питание, поиск, список, карточка, диалог сопряжения.

use std::sync::{Arc, Mutex};

use crate::bluez::{
    format_confirm_code, format_rssi, is_device_path, sort_devices, BtClient, BtDevice, BtPrompt, BtSnapshot, PromptKind,
    UiReply,
};
use crate::ime;
use crate::nav::Effect;
use crate::theme::{self, BLUE, BT, MUSIC};
use crate::widgets::{BtnKind, Canvas, Row};

const DEMO_SCAN: &str = "Демо: эфир не сканировался";
const DEMO_CODE: u32 = 248163;
const A2DP_SINK: &str = "0000110b-0000-1000-8000-00805f9b34fb";
const EMPTY_DEVICES: &str = "Устройств нет";
const LONG_DEVICE_NAME: &str = "Беспроводные наушники с очень длинным русским названием которые не помещаются в строку списка целиком";
/// Левый край подписи ряда — как TEXT_X в widgets.
const TEXT_X: f32 = 72.0;
/// Правый край текста перед шевроном (центр шеврона vw−28).
const CHEVRON_INSET: f32 = 48.0;
const NAME_GAP: f32 = 8.0;
/// Запас на боковые поля глифа: состояние не закрашивает имя посередине знака.
const GLYPH_SLACK: f32 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    List,
    Detail,
    Forget,
    Pair,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Roster {
    List,
    Long,
    Empty,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Pair,
    Connect,
    Disconnect,
    Remove,
}

struct Job {
    kind: JobKind,
    path: String,
    result: Option<Result<(), String>>,
}

#[derive(Clone)]
enum HitKind {
    Power,
    Search,
    Open(String),
    Pair,
    Connect,
    Audio,
    Disconnect,
    AskRemove,
    DoRemove,
    CancelForget,
    PairYes,
    PairNo,
    PairSubmit,
}

struct Hit {
    y0: f32,
    y1: f32,
    kind: HitKind,
}

pub struct BtPage {
    demo: bool,
    client: BtClient,
    snap: BtSnapshot,
    /// Снимок списка, чтобы long/empty не затирали его.
    list_snap: BtSnapshot,
    roster: Roster,
    view: View,
    /// Куда вернуться, закрыв диалог.
    base: View,
    detail: String,
    local_pair: bool,
    pin: String,
    preedit: String,
    prompt_id: u64,
    status: String,
    job: Arc<Mutex<Option<Job>>>,
    hits: Vec<Hit>,
}

impl BtPage {
    pub fn demo() -> Self {
        let mut snap = demo_snapshot();
        sort_devices(&mut snap.devices);
        Self::new(true, BtClient::offline(), snap)
    }

    pub fn live() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::demo();
        }
        let client = BtClient::connect();
        let snap = client.snapshot();
        Self::new(false, client, snap)
    }

    /// "list" — список, "pair" — демо-диалог без шины, "detail" — если путь уже выбран.
    /// "long" — одно-два устройства с длинным именем, "empty" — адаптер включён, устройств нет.
    /// Неизвестное имя не меняет list и pair.
    pub fn show(&mut self, view: &str) {
        match view {
            "pair" => self.open_local_pair(),
            "detail" if !self.detail.is_empty() => {
                self.local_pair = false;
                self.view = View::Detail;
                self.base = View::Detail;
            }
            "detail" | "list" => self.show_roster(Roster::List),
            "long" => self.show_roster(Roster::Long),
            "empty" => self.show_roster(Roster::Empty),
            _ => {}
        }
    }

    pub fn title(&self) -> String {
        if self.pair_visible() {
            let code = self.visible_code();
            if !code.is_empty() && !self.wants_keyboard() {
                return code;
            }
            return "Сопряжение".into();
        }
        if self.view == View::List {
            return "Bluetooth".into();
        }
        self.name_for_path(&self.detail)
    }

    /// Диалог → закрыть диалог. Карточка → список. Список → false.
    pub fn on_back(&mut self) -> bool {
        if self.pair_visible() {
            self.dismiss_pair(true);
            return true;
        }
        if self.view == View::Forget {
            self.view = View::Detail;
            return true;
        }
        if self.view == View::Detail {
            self.view = View::List;
            return true;
        }
        false
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        self.sync_prompt();
        self.hits.clear();
        let snap = self.snap.clone();
        let status = self.status.clone();
        let detail = self.detail.clone();
        let prompt = self.client.agent_prompt();
        if self.local_pair {
            return self.draw_pair(c, &snap, &status, None);
        }
        if self.view == View::Pair {
            if let Some(p) = prompt {
                return self.draw_pair(c, &snap, &status, Some(&p));
            }
        }
        match self.view {
            View::List | View::Pair => self.draw_list(c, &snap, &status),
            View::Detail => self.draw_detail(c, &snap, &status, &detail),
            View::Forget => self.draw_forget(c, &snap, &status, &detail),
        }
    }

    pub fn on_press(&mut self, x: f32, content_y: f32) -> bool {
        let _ = (x, content_y);
        false
    }

    pub fn on_drag(&mut self, _: f32, _: f32) {}

    pub fn on_release(&mut self) {}

    pub fn on_tap(&mut self, x: f32, content_y: f32) -> Effect {
        let _ = x;
        let kind = self.hits.iter().find(|h| content_y >= h.y0 && content_y < h.y1).map(|h| h.kind.clone());
        let Some(kind) = kind else { return Effect::None };
        match kind {
            HitKind::Power => self.toggle_power(),
            HitKind::Search => self.toggle_discovery(),
            HitKind::Open(path) => {
                self.detail = path;
                self.base = View::Detail;
                self.view = View::Detail;
                self.local_pair = false;
                Effect::Dirty
            }
            HitKind::Pair => self.start_action(JobKind::Pair),
            HitKind::Connect | HitKind::Audio => self.start_action(JobKind::Connect),
            HitKind::Disconnect => self.start_action(JobKind::Disconnect),
            HitKind::AskRemove => {
                self.base = View::Detail;
                self.view = View::Forget;
                Effect::Dirty
            }
            HitKind::DoRemove => self.start_action(JobKind::Remove),
            HitKind::CancelForget => {
                self.view = View::Detail;
                Effect::Dirty
            }
            HitKind::PairYes => self.accept_pair(),
            HitKind::PairNo => {
                self.dismiss_pair(true);
                Effect::Dirty
            }
            HitKind::PairSubmit => self.submit_pin(),
        }
    }

    pub fn wants_keyboard(&self) -> bool {
        if self.local_pair {
            return false;
        }
        matches!(self.client.agent_prompt().map(|p| p.kind), Some(PromptKind::Pin | PromptKind::Passkey))
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, text: &str) {
        if !self.wants_keyboard() {
            return;
        }
        ime::apply_commit(&mut self.pin, text);
        self.preedit.clear();
    }

    pub fn preedit_text(&mut self, text: &str) {
        if self.wants_keyboard() {
            self.preedit = text.to_string();
        }
    }

    pub fn delete_surrounding(&mut self, before: usize, after: usize) {
        if self.wants_keyboard() {
            ime::apply_delete(&mut self.pin, before, after);
        }
    }

    pub fn summary(&self) -> String {
        if !self.snap.powered {
            return "Выключено".into();
        }
        if let Some(d) = self.snap.devices.iter().find(|d| d.connected) {
            let name = device_title(d);
            if !name.is_empty() {
                return name;
            }
        }
        "Включено".into()
    }

    pub fn refresh(&mut self) {
        if let Some(msg) = self.client.take_agent_notice() {
            self.status = msg;
        }
        self.sync_prompt();
        if let Some((kind, res)) = self.poll_job() {
            match res {
                Ok(()) => {
                    self.status.clear();
                    if kind == JobKind::Remove {
                        self.view = View::List;
                        self.base = View::List;
                        self.detail.clear();
                    } else if self.view == View::Pair && self.client.agent_prompt().is_none() {
                        self.view = self.base;
                    }
                }
                Err(e) => {
                    self.status = e;
                    if self.view == View::Forget || self.view == View::Pair {
                        self.local_pair = false;
                        self.view = if self.detail.is_empty() { View::List } else { View::Detail };
                    }
                }
            }
        }
        if self.memory_only() {
            return;
        }
        let fresh = self.client.snapshot();
        if self.roster == Roster::List {
            self.snap = fresh;
            self.list_snap = self.snap.clone();
        } else {
            self.list_snap = fresh;
        }
        self.sync_prompt();
    }

    fn new(demo: bool, client: BtClient, snap: BtSnapshot) -> Self {
        let list_snap = snap.clone();
        Self {
            demo,
            client,
            snap,
            list_snap,
            roster: Roster::List,
            view: View::List,
            base: View::List,
            detail: String::new(),
            local_pair: false,
            pin: String::new(),
            preedit: String::new(),
            prompt_id: 0,
            status: String::new(),
            job: Arc::new(Mutex::new(None)),
            hits: Vec::new(),
        }
    }

    fn memory_only(&self) -> bool {
        self.demo || !crate::nav::mutations_allowed()
    }

    fn list_placeholder(&self) -> &'static str {
        if self.roster == Roster::Empty { EMPTY_DEVICES } else { "Никого нет рядом" }
    }

    fn sync_list_cache(&mut self) {
        if self.roster == Roster::List {
            self.list_snap = self.snap.clone();
        }
    }

    fn show_roster(&mut self, roster: Roster) {
        if self.local_pair || self.client.agent_prompt().is_some() {
            self.dismiss_pair(true);
        }
        self.view = View::List;
        self.base = View::List;
        if roster != Roster::List {
            self.status.clear();
        }
        if roster != self.roster {
            self.set_roster(roster);
        }
    }

    fn set_roster(&mut self, roster: Roster) {
        if self.roster == Roster::List && roster != Roster::List {
            self.list_snap = self.snap.clone();
        }
        self.roster = roster;
        match roster {
            Roster::List => {
                self.snap = self.list_snap.clone();
                sort_devices(&mut self.snap.devices);
            }
            Roster::Long => self.snap = long_snapshot(),
            Roster::Empty => self.snap = empty_snapshot(),
        }
    }

    fn pair_visible(&self) -> bool {
        self.local_pair || (self.view == View::Pair && self.client.agent_prompt().is_some())
    }

    fn visible_code(&self) -> String {
        if self.local_pair {
            return format_confirm_code(DEMO_CODE);
        }
        self.client.agent_prompt().map(|p| p.code).unwrap_or_default()
    }

    fn sync_prompt(&mut self) {
        let Some(p) = self.client.agent_prompt() else {
            if self.view == View::Pair && !self.local_pair {
                self.view = self.base;
                self.pin.clear();
                self.preedit.clear();
            }
            return;
        };
        if self.prompt_id != p.id {
            self.prompt_id = p.id;
            self.pin.clear();
            self.preedit.clear();
        }
        if self.local_pair {
            return;
        }
        if self.view != View::Pair {
            self.base = if self.view == View::Detail || self.view == View::Forget { View::Detail } else { View::List };
            self.view = View::Pair;
        }
    }

    fn open_local_pair(&mut self) {
        // «пусто» и «длинные» подменяют снимок. Сопряжение снова берёт обычный список.
        if self.roster != Roster::List {
            self.set_roster(Roster::List);
        }
        if self.view == View::Detail || self.view == View::Forget {
            self.base = View::Detail;
        } else if self.view != View::Pair {
            self.base = View::List;
        }
        self.local_pair = true;
        self.view = View::Pair;
        self.pin.clear();
        self.preedit.clear();
    }

    fn dismiss_pair(&mut self, reject: bool) {
        let prompt = if self.local_pair { None } else { self.client.agent_prompt() };
        self.local_pair = false;
        self.pin.clear();
        self.preedit.clear();
        if let Some(p) = prompt {
            let reply = if reject { UiReply::No } else { UiReply::Yes };
            self.client.agent_reply(p.id, reply);
            if reject && p.kind != PromptKind::Display {
                self.status = "Сопряжение отклонено".into();
            }
        }
        if self.view == View::Pair {
            self.view = self.base;
        }
    }

    fn accept_pair(&mut self) -> Effect {
        if self.local_pair && self.client.agent_prompt().is_none() {
            let path = self.pair_target();
            self.local_pair = false;
            self.view = self.base;
            if !path.is_empty() {
                self.apply_memory(JobKind::Pair, &path);
            }
            return Effect::Dirty;
        }
        if let Some(p) = self.client.agent_prompt() {
            self.client.agent_reply(p.id, UiReply::Yes);
        }
        self.local_pair = false;
        self.view = self.base;
        Effect::Dirty
    }

    fn submit_pin(&mut self) -> Effect {
        let Some(p) = self.client.agent_prompt() else {
            return Effect::None;
        };
        let mut text = self.pin.clone();
        text.push_str(&self.preedit);
        let text = text.trim().to_string();
        if text.is_empty() {
            self.status = "Введите код".into();
            return Effect::Dirty;
        }
        let reply = match p.kind {
            PromptKind::Passkey => match parse_passkey(&text) {
                Some(n) => UiReply::Passkey(n),
                None => {
                    self.status = "Нужен код из цифр".into();
                    return Effect::Dirty;
                }
            },
            _ => UiReply::Text(text),
        };
        self.pin.clear();
        self.preedit.clear();
        self.client.agent_reply(p.id, reply);
        self.view = self.base;
        Effect::Dirty
    }

    fn pair_target(&self) -> String {
        if !self.detail.is_empty() {
            return self.detail.clone();
        }
        self.snap
            .devices
            .iter()
            .find(|d| !d.paired)
            .or_else(|| self.snap.devices.first())
            .map(|d| d.path.clone())
            .unwrap_or_default()
    }

    fn name_for_path(&self, path: &str) -> String {
        self.snap
            .devices
            .iter()
            .find(|d| d.path == path)
            .map(device_title)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "устройство".into())
    }

    fn job_busy(&self) -> bool {
        self.job.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|j| j.result.is_none())
    }

    fn toggle_power(&mut self) -> Effect {
        let on = !self.snap.powered;
        if self.memory_only() {
            self.snap.powered = on;
            if !on {
                self.snap.discovering = false;
                if self.status == DEMO_SCAN {
                    self.status.clear();
                }
            }
            self.sync_list_cache();
            return Effect::Dirty;
        }
        match self.client.set_powered(on) {
            Ok(()) => {
                self.snap = self.client.snapshot();
                if self.snap.error.is_empty() {
                    self.snap.powered = on;
                    if !on {
                        self.snap.discovering = false;
                    }
                }
                self.status.clear();
            }
            Err(e) => self.status = e,
        }
        self.sync_list_cache();
        Effect::Dirty
    }

    fn toggle_discovery(&mut self) -> Effect {
        if !self.snap.powered {
            return Effect::None;
        }
        let want = !self.snap.discovering;
        if self.memory_only() {
            self.snap.discovering = want;
            if want {
                self.status = DEMO_SCAN.into();
            } else if self.status == DEMO_SCAN {
                self.status.clear();
            }
            self.sync_list_cache();
            return Effect::Dirty;
        }
        let res = if want { self.client.start_discovery() } else { self.client.stop_discovery() };
        match res {
            Ok(()) => {
                self.snap = self.client.snapshot();
                if self.snap.error.is_empty() {
                    self.snap.discovering = want;
                }
                self.status.clear();
            }
            Err(e) => self.status = e,
        }
        self.sync_list_cache();
        Effect::Dirty
    }

    fn start_action(&mut self, kind: JobKind) -> Effect {
        let path = self.detail.clone();
        if path.is_empty() {
            return Effect::None;
        }
        if self.job_busy() {
            return Effect::None;
        }
        if !is_device_path(&path) {
            self.status = "Некорректный путь устройства".into();
            return Effect::Dirty;
        }
        if self.memory_only() {
            if kind == JobKind::Pair {
                self.open_local_pair();
                return Effect::Dirty;
            }
            self.apply_memory(kind, &path);
            return Effect::Dirty;
        }
        self.status = match kind {
            JobKind::Pair => "Сопряжение…".into(),
            JobKind::Connect => "Подключение…".into(),
            JobKind::Disconnect => "Отключение…".into(),
            JobKind::Remove => "Удаление…".into(),
        };
        {
            let mut slot = self.job.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(Job { kind, path: path.clone(), result: None });
        }
        let slot = Arc::clone(&self.job);
        let client = self.client.clone();
        std::thread::spawn(move || {
            let result = match kind {
                JobKind::Pair => client.pair(&path),
                JobKind::Connect => client.connect_dev(&path),
                JobKind::Disconnect => client.disconnect_dev(&path),
                JobKind::Remove => client.remove(&path),
            };
            let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = g.as_mut() {
                if job.path == path && job.kind == kind && job.result.is_none() {
                    job.result = Some(result);
                }
            }
        });
        Effect::Dirty
    }

    fn apply_memory(&mut self, kind: JobKind, path: &str) {
        match kind {
            JobKind::Pair => {
                if let Some(d) = self.snap.devices.iter_mut().find(|d| d.path == path) {
                    d.paired = true;
                }
                self.status.clear();
            }
            JobKind::Connect => {
                if let Some(d) = self.snap.devices.iter_mut().find(|d| d.path == path) {
                    d.connected = true;
                    d.paired = true;
                }
                self.status.clear();
            }
            JobKind::Disconnect => {
                if let Some(d) = self.snap.devices.iter_mut().find(|d| d.path == path) {
                    d.connected = false;
                }
                self.status.clear();
            }
            JobKind::Remove => {
                self.snap.devices.retain(|d| d.path != path);
                self.view = View::List;
                self.base = View::List;
                self.detail.clear();
                self.status.clear();
            }
        }
        sort_devices(&mut self.snap.devices);
        self.sync_list_cache();
    }

    fn poll_job(&mut self) -> Option<(JobKind, Result<(), String>)> {
        let mut g = self.job.lock().unwrap_or_else(|e| e.into_inner());
        let ready = g.as_ref().is_some_and(|j| j.result.is_some());
        if !ready {
            return None;
        }
        let job = g.take()?;
        Some((job.kind, job.result.unwrap_or(Err("Ошибка BlueZ".into()))))
    }

    fn draw_list(&mut self, c: &mut Canvas, snap: &BtSnapshot, status: &str) -> f32 {
        let mut y = 0.0;
        let power = Row {
            icon_bg: BLUE,
            glyph: BT,
            title: "Bluetooth",
            subtitle: None,
            trailing: None,
            chevron: false,
        };
        y = self.hit_h(c, y, |c, y| c.toggle(y, &power, snap.powered), HitKind::Power);

        if !snap.powered {
            y = paint_notes(c, y, &snap.error, status);
            y += c.empty(y, "Bluetooth выключен");
            return y + 24.0;
        }

        let search = if snap.discovering { "Остановить поиск" } else { "Поиск" };
        let kind = if snap.discovering { BtnKind::Secondary } else { BtnKind::Primary };
        y = self.button(c, y, search, kind, HitKind::Search);
        y = paint_notes(c, y, &snap.error, status);

        let paired: Vec<&BtDevice> = snap.devices.iter().filter(|d| d.paired).collect();
        let found: Vec<&BtDevice> = snap.devices.iter().filter(|d| !d.paired).collect();
        if paired.is_empty() && found.is_empty() {
            y += c.empty(y, self.list_placeholder());
            return y + 24.0;
        }
        if !paired.is_empty() {
            y += c.section(y, "Сопряжённые");
            y = self.device_rows(c, y, &paired);
        }
        if !found.is_empty() {
            y += c.section(y, "Рядом");
            y = self.device_rows(c, y, &found);
        }
        y + 24.0
    }

    fn device_rows(&mut self, c: &mut Canvas, mut y: f32, devices: &[&BtDevice]) -> f32 {
        for dev in devices {
            let title = device_title(dev);
            let sub = device_sub(dev);
            let state = presence(dev);
            let glyph = glyph_for(dev);
            let full = dev.rssi != 0;
            let path = dev.path.clone();
            y = self.hit_h(
                c,
                y,
                |c, y| paint_device_row(c, y, &title, &sub, full, state, glyph),
                HitKind::Open(path),
            );
        }
        y
    }

    fn draw_detail(&mut self, c: &mut Canvas, snap: &BtSnapshot, status: &str, path: &str) -> f32 {
        let Some(dev) = snap.devices.iter().find(|d| d.path == path) else {
            return c.paragraph(0.0, "Устройство недоступно") + 24.0;
        };
        let mut y = 0.0;
        y += c.kv(y, "Адрес", &dev.address);
        let state = presence(dev);
        y += c.kv(y, "Состояние", state);
        let rssi = if dev.rssi != 0 { Some(format_rssi(dev.rssi)) } else { None };
        if let Some(rssi) = rssi.as_deref() {
            y += c.kv(y, "Сигнал", rssi);
        }
        y = paint_notes(c, y, &snap.error, status);
        if !dev.paired {
            y = self.button(c, y, "Сопрячь", BtnKind::Primary, HitKind::Pair);
        } else if dev.connected {
            y = self.button(c, y, "Отключить", BtnKind::Secondary, HitKind::Disconnect);
        } else {
            y = self.button(c, y, "Подключить", BtnKind::Primary, HitKind::Connect);
        }
        if has_audio(&dev.uuids) {
            y = self.button(c, y, "Подключить звук", BtnKind::Primary, HitKind::Audio);
        }
        y = self.button(c, y, "Забыть", BtnKind::Danger, HitKind::AskRemove);
        y + 24.0
    }

    fn draw_forget(&mut self, c: &mut Canvas, snap: &BtSnapshot, status: &str, path: &str) -> f32 {
        let name = snap.devices.iter().find(|d| d.path == path).map(device_title).unwrap_or_else(|| "устройство".into());
        let mut y = 0.0;
        let question = format!("Забыть „{name}“?");
        y += c.paragraph(y, &question);
        y = self.button(c, y, "Да", BtnKind::Danger, HitKind::DoRemove);
        y = self.button(c, y, "Отмена", BtnKind::Secondary, HitKind::CancelForget);
        if !status.is_empty() {
            y += c.paragraph(y, status);
        }
        y + 24.0
    }

    fn draw_pair(&mut self, c: &mut Canvas, snap: &BtSnapshot, status: &str, prompt: Option<&BtPrompt>) -> f32 {
        let (name, code, kind, service, entered, keyboard) = if let Some(p) = prompt {
            let keyboard = matches!(p.kind, PromptKind::Pin | PromptKind::Passkey);
            (self.name_of(snap, &p.path), p.code.clone(), p.kind, p.service.clone(), p.entered, keyboard)
        } else {
            let name = if !self.detail.is_empty() {
                self.name_of(snap, &self.detail)
            } else {
                snap.devices.first().map(device_title).unwrap_or_else(|| "устройство".into())
            };
            (name, format_confirm_code(DEMO_CODE), PromptKind::Confirm, String::new(), 0, false)
        };
        let mut y = 0.0;
        let question = if kind == PromptKind::Service {
            format!("Разрешить службу для „{name}“?")
        } else {
            format!("Сопрячь „{name}“?")
        };
        y += c.paragraph(y, &question);
        if !code.is_empty() {
            y += paint_code(c, y, &code);
        }
        if !service.is_empty() {
            let line = format!("Служба {service}");
            y += c.paragraph(y, &line);
        }
        if entered > 0 {
            let line = format!("Введено цифр: {entered}");
            y += c.paragraph(y, &line);
        }
        if keyboard {
            let shown = ime::apply_preedit_visible(&self.pin, &self.preedit, false);
            y += c.field(y, "Код", &shown, true, false);
            y = self.button(c, y, "Подтвердить", BtnKind::Primary, HitKind::PairSubmit);
            y = self.button(c, y, "Нет", BtnKind::Secondary, HitKind::PairNo);
        } else if kind != PromptKind::Display {
            y = self.button(c, y, "Да", BtnKind::Primary, HitKind::PairYes);
            y = self.button(c, y, "Нет", BtnKind::Secondary, HitKind::PairNo);
        }
        if !status.is_empty() {
            y += c.paragraph(y, status);
        }
        y + 24.0
    }

    fn name_of(&self, snap: &BtSnapshot, path: &str) -> String {
        snap.devices
            .iter()
            .find(|d| d.path == path)
            .map(device_title)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "устройство".into())
    }

    fn button(&mut self, c: &mut Canvas, y: f32, label: &str, kind: BtnKind, hit: HitKind) -> f32 {
        self.hit_h(c, y, |c, y| c.button(y, label, kind), hit)
    }

    fn hit_h(&mut self, c: &mut Canvas, y: f32, paint: impl FnOnce(&mut Canvas, f32) -> f32, hit: HitKind) -> f32 {
        let y0 = y;
        let h = paint(c, y);
        self.hits.push(Hit { y0, y1: y0 + h, kind: hit });
        y + h
    }
}

fn paint_notes(c: &mut Canvas, mut y: f32, error: &str, status: &str) -> f32 {
    if !error.is_empty() {
        y += c.paragraph(y, error);
    }
    if !status.is_empty() && status != error {
        y += c.paragraph(y, status);
    }
    y
}

fn device_title(d: &BtDevice) -> String {
    if d.name.is_empty() { d.address.clone() } else { d.name.clone() }
}

fn device_sub(d: &BtDevice) -> String {
    // Адрес остаётся на карточке: в ряду только уровень, целиком.
    if d.rssi != 0 { format_rssi(d.rssi) } else { d.address.clone() }
}

/// Ширина имени слева от состояния. Правый край состояния не дальше vw−12.
fn name_max_width(vw: f32, state_w: f32) -> f32 {
    let pad = crate::widgets::PAD;
    let right = (vw - CHEVRON_INSET).min(vw - pad);
    let state_x = (right - state_w).max(TEXT_X);
    (state_x - NAME_GAP - GLYPH_SLACK - TEXT_X).max(0.0)
}

/// Укладка имени: короче исходной и с «…», если не влезает в `max_w`. Режется по границе глифа.
fn layout_device_name(name: &str, max_w: f32, mut measure: impl FnMut(&str) -> f32) -> String {
    if name.is_empty() || !(max_w > 0.0) {
        return String::new();
    }
    if measure(name) <= max_w {
        return name.to_string();
    }
    let mut kept = String::new();
    for ch in name.chars() {
        let mut trial = kept.clone();
        trial.push(ch);
        trial.push('\u{2026}');
        if measure(&trial) > max_w {
            break;
        }
        kept.push(ch);
    }
    while kept.ends_with(' ') {
        kept.pop();
    }
    if kept.is_empty() {
        "\u{2026}".to_string()
    } else {
        kept.push('\u{2026}');
        kept
    }
}

fn text_style(medium: bool, dp: f32, rgb: [u8; 3]) -> n9_gfx::TextStyle {
    let dp = theme::dp_text(dp);
    let rgb = theme::live(rgb);
    let color = n9_gfx::Color::rgba(rgb[0], rgb[1], rgb[2], 255);
    if medium { n9_gfx::TextStyle::medium(dp, color) } else { n9_gfx::TextStyle::regular(dp, color) }
}

fn solid(rgb: [u8; 3]) -> n9_gfx::Color {
    n9_gfx::Color::rgba(rgb[0], rgb[1], rgb[2], 255)
}

fn paint_device_row(
    c: &mut Canvas,
    y: f32,
    name: &str,
    sub: &str,
    sub_full: bool,
    state: &str,
    glyph: char,
) -> f32 {
    use crate::widgets::{HEADER_H, PAD, ROW_PLAIN, ROW_SUB};
    let h = if sub.is_empty() { ROW_PLAIN } else { ROW_SUB };
    let vy = y - c.scroll + HEADER_H;
    if !(vy + h > HEADER_H && vy < c.vh) {
        return h;
    }
    let pressed = matches!(c.pressed_y, Some(py) if py >= y && py < y + h);
    let card_w = (c.vw - 2.0 * PAD).max(0.0);
    let card_h = (h - 8.0).max(0.0);
    if card_w > 0.5 && card_h > 0.5 {
        let bg = if pressed { theme::HIGHLIGHT } else { theme::CARD };
        let rad = 10.0_f32.min(card_w.min(card_h) / 2.0);
        c.cv.rrect(n9_gfx::Rect::new(PAD, vy + 4.0, card_w, card_h), rad, solid(theme::live(bg)));
    }
    let cx = PAD + 28.0;
    let cy = vy + h * 0.5;
    let r = 20.0_f32.max(0.5 / c.cv.scale.max(0.1));
    // Кружок значка — BLUE, не live().
    c.cv.circle(cx, cy, r, solid(BLUE));
    c.cv.icon(glyph, cx, cy, 22.0, solid(theme::WHITE));
    c.cv.icon(theme::CHEVRON, c.vw - 28.0, cy, 24.0, solid(theme::live(theme::TEXT_DIM)));

    let state_st = text_style(false, 14.0, theme::TEXT_DIM);
    let state_w = if state.is_empty() { 0.0 } else { c.cv.measure(state, &state_st) };
    let right = (c.vw - CHEVRON_INSET).min(c.vw - PAD);
    let state_x = (right - state_w).max(TEXT_X);
    let name_max = name_max_width(c.vw, state_w);
    let title_st = text_style(true, 16.0, theme::TEXT);
    let fitted = layout_device_name(name, name_max, |s| c.cv.measure(s, &title_st));
    if !state.is_empty() {
        let st_top = vy + (h - state_st.line_h()) * 0.5;
        c.cv.text(state_x, st_top, state, &state_st);
    }
    if sub.is_empty() {
        let top = vy + (h - title_st.line_h()) * 0.5;
        c.cv.text(TEXT_X, top, &fitted, &title_st);
    } else {
        let sub_st = text_style(false, 13.0, theme::TEXT_DIM);
        let th = title_st.line_h();
        let sh = sub_st.line_h();
        let gap = 2.0;
        let top = vy + (h - (th + gap + sh)) * 0.5;
        c.cv.text(TEXT_X, top, &fitted, &title_st);
        let edge = (c.vw - PAD - TEXT_X).max(0.0);
        let sub_draw = if sub_full {
            sub.to_string()
        } else {
            layout_device_name(sub, edge.min(name_max), |s| c.cv.measure(s, &sub_st))
        };
        c.cv.text(TEXT_X, top + th + gap, &sub_draw, &sub_st);
    }
    h
}

fn paint_code(c: &mut Canvas, y: f32, code: &str) -> f32 {
    const H: f32 = 72.0;
    let vy = y - c.scroll + crate::widgets::HEADER_H;
    if !code.is_empty() && vy + H > crate::widgets::HEADER_H && vy < c.vh {
        let st = text_style(true, 36.0, theme::TEXT);
        let w = c.cv.measure(code, &st);
        let x = ((c.vw - w) * 0.5).max(crate::widgets::PAD);
        c.cv.text(x, vy + (H - st.line_h()) * 0.5, code, &st);
    }
    H
}

fn presence(d: &BtDevice) -> &'static str {
    if d.connected {
        "Подключено"
    } else if d.paired {
        "Сопряжено"
    } else {
        "Рядом"
    }
}

fn glyph_for(d: &BtDevice) -> char {
    if has_audio(&d.uuids) { MUSIC } else { BT }
}

fn has_audio(uuids: &[String]) -> bool {
    const PFX: &[&str] = &[
        "0000110a", // A2DP Source
        "0000110b", // A2DP Sink
        "00001108", // HSP
        "00001112", // HSP AG
        "0000111e", // HFP
        "0000111f", // HFP AG
    ];
    uuids.iter().any(|u| {
        let u = u.to_ascii_lowercase();
        PFX.iter().any(|p| u.starts_with(p))
    })
}

fn parse_passkey(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn demo_snapshot() -> BtSnapshot {
    BtSnapshot {
        powered: true,
        discovering: false,
        error: String::new(),
        devices: vec![
            BtDevice {
                path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_10".into(),
                address: "AA:BB:CC:DD:EE:10".into(),
                name: "Наушники".into(),
                paired: true,
                connected: true,
                rssi: -40,
                uuids: vec![A2DP_SINK.into()],
            },
            BtDevice {
                path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_11".into(),
                address: "AA:BB:CC:DD:EE:11".into(),
                name: "Телефон".into(),
                paired: true,
                connected: false,
                rssi: -62,
                uuids: Vec::new(),
            },
            BtDevice {
                path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_12".into(),
                address: "AA:BB:CC:DD:EE:12".into(),
                name: "Часы с очень длинным названием которые не влезают в строку списка".into(),
                paired: false,
                connected: false,
                rssi: -78,
                uuids: Vec::new(),
            },
        ],
    }
}

fn empty_snapshot() -> BtSnapshot {
    BtSnapshot {
        powered: true,
        discovering: false,
        error: String::new(),
        devices: Vec::new(),
    }
}

fn long_snapshot() -> BtSnapshot {
    let mut snap = BtSnapshot {
        powered: true,
        discovering: false,
        error: String::new(),
        devices: vec![
            BtDevice {
                path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_20".into(),
                address: "AA:BB:CC:DD:EE:20".into(),
                name: LONG_DEVICE_NAME.into(),
                paired: true,
                connected: true,
                rssi: -40,
                uuids: vec![A2DP_SINK.into()],
            },
            BtDevice {
                path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_21".into(),
                address: "AA:BB:CC:DD:EE:21".into(),
                name: "Колонка".into(),
                paired: false,
                connected: false,
                rssi: -55,
                uuids: Vec::new(),
            },
        ],
    };
    sort_devices(&mut snap.devices);
    snap
}

#[cfg(test)]
mod tests {
    use super::{has_audio, parse_passkey, BtPage};

    #[test]
    fn demo_summary_back_and_pair_dialog() {
        let mut page = BtPage::demo();
        assert_eq!(page.summary(), "Наушники");
        assert_eq!(page.title(), "Bluetooth");
        assert!(!page.wants_keyboard());
        assert!(!page.keyboard_secret());
        assert!(!page.on_back());
        assert!(page.snap.powered);
        assert!(!page.snap.discovering);
        assert_eq!(page.snap.devices.len(), 3);
        assert!(page.snap.devices[0].connected && page.snap.devices[0].paired);
        assert_eq!(page.snap.devices[0].name, "Наушники");
        assert!(page.snap.devices[1].paired && !page.snap.devices[1].connected);
        assert_eq!(page.snap.devices[1].name, "Телефон");
        assert!(!page.snap.devices[2].paired);
        assert!(page.snap.devices[2].name.chars().count() > 24);
        assert!(has_audio(&page.snap.devices[0].uuids));
        assert!(!has_audio(&page.snap.devices[1].uuids));

        page.show("nope");
        assert_eq!(page.title(), "Bluetooth");
        page.show("list");
        assert_eq!(page.title(), "Bluetooth");

        page.show("pair");
        assert_eq!(page.title(), "248163");
        assert!(!page.wants_keyboard());
        assert!(page.on_back());
        assert_eq!(page.title(), "Bluetooth");

        page.detail = page.snap.devices[0].path.clone();
        page.show("detail");
        assert_eq!(page.title(), "Наушники");
        assert!(page.on_back());
        assert_eq!(page.title(), "Bluetooth");
        assert!(!page.on_back());

        page.snap.powered = false;
        assert_eq!(page.summary(), "Выключено");
        page.snap.powered = true;
        page.snap.devices[0].connected = false;
        assert_eq!(page.summary(), "Включено");
    }

    #[test]
    fn empty_has_no_demo_long_name_fits_pair_stays() {
        let mut page = BtPage::demo();
        page.show("empty");
        assert!(page.snap.powered);
        assert!(!page.snap.discovering);
        assert!(page.snap.error.is_empty());
        assert!(page.snap.devices.is_empty());
        assert!(page.snap.devices.iter().all(|d| d.name != "Наушники" && d.name != "Телефон"));
        assert_eq!(page.list_placeholder(), "Устройств нет");
        assert!(!page.list_placeholder().contains("недоступно"));
        assert!(!page.list_placeholder().to_lowercase().contains("отключено"));
        assert_eq!(page.summary(), "Включено");
        assert_eq!(page.title(), "Bluetooth");
        page.show("nope");
        assert!(page.snap.devices.is_empty());

        page.show("long");
        assert!(page.snap.devices.len() <= 2 && !page.snap.devices.is_empty());
        let long = page
            .snap
            .devices
            .iter()
            .find(|d| d.name.chars().count() >= 70)
            .expect("long name");
        assert!(long.connected);
        assert_eq!(long.rssi, -40);
        assert_eq!(super::format_rssi(long.rssi), "−40 дБм");
        let vw = 1080.0 / 2.75;
        let state_w = est("Подключено", 14.0);
        let max_w = super::name_max_width(vw, state_w);
        let fitted = super::layout_device_name(&long.name, max_w, |s| est(s, 16.0));
        assert!(fitted.chars().count() < long.name.chars().count());
        assert!(fitted.contains('\u{2026}'));
        assert!(long.name.starts_with(fitted.trim_end_matches('\u{2026}')));
        assert!(est(&fitted, 16.0) <= max_w + 0.01);
        let rssi = super::format_rssi(-40);
        assert_eq!(rssi, "−40 дБм");
        assert!(super::TEXT_X + est(&rssi, 13.0) <= vw - 12.0);
        page.show("zzz");
        assert!(page.snap.devices.iter().any(|d| d.name.chars().count() >= 70));

        page.show("pair");
        assert_eq!(page.title(), "248163");
        assert!(page.snap.devices.iter().any(|d| d.name == "Наушники"));
        page.show("no-such");
        assert_eq!(page.title(), "248163");

        page.show("list");
        assert_eq!(page.title(), "Bluetooth");
        assert_eq!(page.snap.devices.len(), 3);
        assert_eq!(page.snap.devices[0].name, "Наушники");
        assert!(page.snap.devices.iter().any(|d| d.name == "Телефон"));
    }

    fn est(s: &str, dp: f32) -> f32 {
        s.chars().map(|ch| if ch.is_ascii() { dp * 0.56 } else { dp * 0.62 }).sum()
    }

    #[test]
    fn passkey_digits_only() {
        assert_eq!(parse_passkey("000042"), Some(42));
        assert_eq!(parse_passkey("248163"), Some(248163));
        assert_eq!(parse_passkey(""), None);
        assert_eq!(parse_passkey("12ab"), None);
        assert_eq!(parse_passkey("1234567"), None);
    }
}
