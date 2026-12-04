//! Мобильная сеть. Модем только читается; данные, роуминг и APN — NetworkManager.

use crate::ime;
use crate::modem::{
    demo_snapshot, read_mobile_radio, redact_apn_error, set_roaming, set_wwan, upsert_apn, Apn,
    ApnWrite, GsmProfile, ModemClient, ModemSnapshot,
};
use crate::nav::Effect;
use crate::widgets::{row_height, BtnKind, Row, BTN_H, FIELD_H, HEADER_H, PAD};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Mobile,
    Apn,
    Edit,
}

/// Кадр дампа поверх обычного снимка. `None` — живые поля страницы.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fixture {
    None,
    Long,
    Empty,
    ApnEmpty,
    Confirm,
}

/// Цель тумблера. Пока висит — NM не зовётся.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Data(bool),
    Roam(bool),
}

struct FixtureStash {
    snap: ModemSnapshot,
    wwan: bool,
    roaming_on: bool,
    nm_profiles: Vec<GsmProfile>,
    network_name: String,
}

struct Plan {
    h: f32,
    hit: Option<Hit>,
    kind: PlanKind,
}

enum PlanKind {
    Ask(String),
    Btn(String, BtnKind),
    Data(bool),
    Roam(bool, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Apn,
    User,
    Pass,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Data,
    Roam,
    Accept,
    Cancel,
    OpenApn,
    OpenNm(usize),
    Add,
    Save,
    Ip(&'static str),
    Focus(Field),
}

struct Zone {
    y0: f32,
    y1: f32,
    hit: Hit,
}

pub struct MobilePage {
    demo: bool,
    modem: ModemClient,
    view: View,
    snap: ModemSnapshot,
    wwan: bool,
    roaming_on: bool,
    nm_profiles: Vec<GsmProfile>,
    nm_error: String,
    status: String,
    edit_path: String,
    edit_id: String,
    edit_apn: String,
    edit_user: String,
    edit_pass: String,
    edit_preedit: String,
    edit_ip: String,
    focus: Option<Field>,
    fixture: Fixture,
    pending: Option<Pending>,
    stash: Option<FixtureStash>,
    /// Имя сети. Пустое — отдельный ряд не рисуется.
    network_name: String,
    zones: Vec<Zone>,
}

impl MobilePage {
    pub fn demo() -> Self {
        let mut page = Self::blank(true, ModemClient::offline());
        page.snap = demo_snapshot();
        page.wwan = true;
        page.roaming_on = false;
        page.nm_profiles = vec![GsmProfile {
            path: "demo:internet".into(),
            id: "internet".into(),
            apn: "internet".into(),
            username: String::new(),
            ip_type: "ipv4v6".into(),
            home_only: true,
            active: true,
        }];
        page
    }

    pub fn live() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::demo();
        }
        let modem = ModemClient::connect();
        let mut page = Self::blank(false, modem);
        page.refresh();
        page
    }

    pub fn show(&mut self, view: &str) {
        if matches!(view, "mobile" | "apn" | "apn-edit") {
            self.leave_fixture();
            self.pending = None;
        }
        let next = match view {
            "apn" | "apn-empty" => View::Apn,
            "apn-edit" => View::Edit,
            _ => View::Mobile,
        };
        if self.view != next {
            if self.view == View::Edit {
                self.wipe_secret();
                self.focus = None;
            }
            if next == View::Edit {
                self.clear_form();
                self.prefill_edit();
            }
            self.status.clear();
        }
        self.view = next;
        match view {
            "mobile-long" => self.enter_long(),
            "mobile-empty" => self.enter_empty(),
            "apn-empty" => self.enter_apn_empty(),
            "mobile-confirm" => self.enter_confirm_data(),
            "mobile-confirm-roam" => self.enter_confirm_roam(),
            _ => {}
        }
    }

    pub fn title(&self) -> String {
        match self.view {
            View::Mobile => "Мобильная сеть".into(),
            View::Apn => "Точки доступа".into(),
            View::Edit => "Точка доступа".into(),
        }
    }

    pub fn on_back(&mut self) -> bool {
        if self.pending.is_some() {
            self.pending = None;
            return true;
        }
        match self.view {
            View::Edit => {
                self.wipe_secret();
                self.focus = None;
                self.view = View::Apn;
                true
            }
            View::Apn => {
                self.view = View::Mobile;
                true
            }
            View::Mobile => false,
        }
    }

    pub fn draw(&mut self, c: &mut crate::widgets::Canvas) -> f32 {
        self.zones.clear();
        match self.view {
            View::Mobile => self.draw_mobile(c),
            View::Apn => self.draw_apn(c),
            View::Edit => self.draw_edit(c),
        }
    }

    pub fn on_press(&mut self, x: f32, content_y: f32) -> bool {
        let _ = (x, content_y);
        false
    }

    pub fn on_drag(&mut self, x: f32, content_y: f32) {
        let _ = (x, content_y);
    }

    pub fn on_release(&mut self) {}

    pub fn on_tap(&mut self, x: f32, content_y: f32) -> crate::nav::Effect {
        let _ = x;
        let hit = self
            .zones
            .iter()
            .find(|z| content_y >= z.y0 && content_y < z.y1)
            .map(|z| z.hit);
        let Some(hit) = hit else { return Effect::None };
        match hit {
            Hit::Data => self.ask_data(),
            Hit::Roam => self.ask_roam(),
            Hit::Accept => self.accept_pending(),
            Hit::Cancel => self.dismiss_pending(),
            Hit::OpenApn => {
                self.pending = None;
                self.status.clear();
                self.view = View::Apn;
                Effect::Dirty
            }
            Hit::OpenNm(i) => {
                let Some(profile) = self.nm_profiles.get(i).cloned() else {
                    return Effect::None;
                };
                self.open_profile(&profile)
            }
            Hit::Add => {
                self.clear_form();
                self.status.clear();
                self.view = View::Edit;
                Effect::Dirty
            }
            Hit::Save => self.save(),
            Hit::Ip(ip) => {
                self.edit_ip = ip.to_string();
                Effect::Dirty
            }
            Hit::Focus(field) => {
                if self.focus != Some(field) {
                    self.commit_preedit();
                    self.focus = Some(field);
                    self.edit_preedit.clear();
                }
                Effect::Dirty
            }
        }
    }

    pub fn wants_keyboard(&self) -> bool {
        self.view == View::Edit && self.focus.is_some()
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, text: &str) {
        if !self.wants_keyboard() {
            return;
        }
        self.edit_preedit.clear();
        if let Some(buf) = self.focus_buf() {
            ime::apply_commit(buf, text);
        }
    }

    pub fn preedit_text(&mut self, text: &str) {
        if self.wants_keyboard() {
            self.edit_preedit = text.to_string();
        }
    }

    pub fn delete_surrounding(&mut self, before: usize, after: usize) {
        if !self.wants_keyboard() {
            return;
        }
        self.edit_preedit.clear();
        if let Some(buf) = self.focus_buf() {
            ime::apply_delete(buf, before, after);
        }
    }

    pub fn summary(&self) -> String {
        if !self.snap.sim_present {
            return "Нет SIM".into();
        }
        if !self.wwan {
            return "Данные выключены".into();
        }
        if !self.snap.operator_name.is_empty() {
            return self.snap.operator_name.clone();
        }
        "Нет SIM".into()
    }

    pub fn refresh(&mut self) {
        if self.memory_only() {
            return;
        }
        self.snap = self.modem.snapshot();
        let radio = read_mobile_radio();
        if radio.error.is_empty() {
            self.wwan = radio.wwan_enabled;
            self.roaming_on = radio.roaming;
            self.nm_profiles = radio.profiles;
            self.nm_error.clear();
        } else {
            self.nm_error = radio.error;
        }
        self.snap.data_enabled = self.wwan;
    }

    fn blank(demo: bool, modem: ModemClient) -> Self {
        Self {
            demo,
            modem,
            view: View::Mobile,
            snap: ModemSnapshot::default(),
            wwan: false,
            roaming_on: false,
            nm_profiles: Vec::new(),
            nm_error: String::new(),
            status: String::new(),
            edit_path: String::new(),
            edit_id: String::new(),
            edit_apn: String::new(),
            edit_user: String::new(),
            edit_pass: String::new(),
            edit_preedit: String::new(),
            edit_ip: "ipv4v6".into(),
            focus: None,
            fixture: Fixture::None,
            pending: None,
            stash: None,
            network_name: String::new(),
            zones: Vec::new(),
        }
    }

    fn memory_only(&self) -> bool {
        self.demo || !crate::nav::mutations_allowed()
    }

    fn prefix_plan(&self) -> Vec<Plan> {
        let mut out = Vec::new();
        if let Some(p) = self.pending {
            let (q, yes) = ask_copy(p);
            out.push(Plan {
                h: ASK_H,
                hit: None,
                kind: PlanKind::Ask(q.into()),
            });
            out.push(Plan {
                h: BTN_H,
                hit: Some(Hit::Accept),
                kind: PlanKind::Btn(yes.into(), BtnKind::Primary),
            });
            out.push(Plan {
                h: BTN_H,
                hit: Some(Hit::Cancel),
                kind: PlanKind::Btn("Отмена".into(), BtnKind::Secondary),
            });
        }
        out.push(Plan {
            h: row_height(false),
            hit: Some(Hit::Data),
            kind: PlanKind::Data(self.wwan),
        });
        let sub = if self.roaming_on {
            "Вне домашней сети"
        } else {
            "Только домашняя сеть"
        };
        out.push(Plan {
            h: row_height(true),
            hit: Some(Hit::Roam),
            kind: PlanKind::Roam(self.roaming_on, sub.into()),
        });
        out
    }

    fn paint_plan(&self, c: &mut crate::widgets::Canvas, y: f32, item: &Plan) {
        match &item.kind {
            PlanKind::Ask(q) => {
                let _ = c.paragraph(y, q);
            }
            PlanKind::Btn(label, kind) => {
                c.button(y, label, *kind);
            }
            PlanKind::Data(on) => {
                let row = Row {
                    icon_bg: crate::theme::TEAL,
                    glyph: crate::theme::CELL,
                    title: "Мобильные данные",
                    subtitle: None,
                    trailing: None,
                    chevron: false,
                };
                c.toggle(y, &row, *on);
            }
            PlanKind::Roam(on, sub) => {
                let row = Row {
                    icon_bg: crate::theme::TEAL,
                    glyph: crate::theme::CELL,
                    title: "Роуминг данных",
                    subtitle: Some(sub.as_str()),
                    trailing: None,
                    chevron: false,
                };
                c.toggle(y, &row, *on);
            }
        }
    }

    fn enter_long(&mut self) {
        self.restore_fixture();
        self.stash_fixture();
        self.fixture = Fixture::Long;
        self.pending = None;
        self.view = View::Mobile;
        self.snap.operator_name = LONG_OPERATOR.into();
        self.snap.sim_operator = LONG_OPERATOR.into();
        self.network_name = LONG_NETWORK.into();
        self.snap.present = true;
        self.snap.sim_present = true;
    }

    fn enter_empty(&mut self) {
        self.restore_fixture();
        self.stash_fixture();
        self.fixture = Fixture::Empty;
        self.pending = None;
        self.view = View::Mobile;
        self.snap = ModemSnapshot::default();
        self.nm_profiles.clear();
        self.network_name.clear();
        self.nm_error.clear();
        self.status.clear();
    }

    fn enter_apn_empty(&mut self) {
        self.restore_fixture();
        self.stash_fixture();
        self.fixture = Fixture::ApnEmpty;
        self.pending = None;
        self.view = View::Apn;
        self.nm_profiles.clear();
        self.snap.apns.clear();
        self.status.clear();
    }

    fn enter_confirm_data(&mut self) {
        self.restore_fixture();
        self.stash_fixture();
        self.fixture = Fixture::Confirm;
        self.view = View::Mobile;
        self.wwan = true;
        self.snap.data_enabled = true;
        self.snap.present = true;
        self.pending = Some(Pending::Data(false));
    }

    fn enter_confirm_roam(&mut self) {
        self.restore_fixture();
        self.stash_fixture();
        self.fixture = Fixture::Confirm;
        self.view = View::Mobile;
        self.roaming_on = false;
        self.snap.present = true;
        self.pending = Some(Pending::Roam(true));
    }

    fn leave_fixture(&mut self) {
        self.restore_fixture();
    }

    fn restore_fixture(&mut self) {
        self.fixture = Fixture::None;
        let Some(saved) = self.stash.take() else {
            return;
        };
        self.snap = saved.snap;
        self.wwan = saved.wwan;
        self.roaming_on = saved.roaming_on;
        self.nm_profiles = saved.nm_profiles;
        self.network_name = saved.network_name;
    }

    fn stash_fixture(&mut self) {
        if self.stash.is_some() {
            return;
        }
        self.stash = Some(FixtureStash {
            snap: self.snap.clone(),
            wwan: self.wwan,
            roaming_on: self.roaming_on,
            nm_profiles: self.nm_profiles.clone(),
            network_name: self.network_name.clone(),
        });
    }

    #[cfg(test)]
    fn has_apn_rows(&self) -> bool {
        if !self.nm_profiles.is_empty() {
            return true;
        }
        self.snap.apns.iter().any(|a| !a.apn.is_empty())
    }

    /// Строки текущего вида. Пароль сюда не попадает.
    #[cfg(test)]
    fn preview(&self) -> String {
        let mut lines = Vec::new();
        if let Some(p) = self.pending {
            let (q, yes) = ask_copy(p);
            lines.push(q.to_string());
            lines.push(yes.to_string());
            lines.push("Отмена".into());
        }
        match self.view {
            View::Mobile => {
                lines.push("Мобильные данные".into());
                lines.push(
                    if self.roaming_on {
                        "Вне домашней сети"
                    } else {
                        "Только домашняя сеть"
                    }
                    .into(),
                );
                if self.fixture == Fixture::Empty {
                    lines.push(EMPTY_MODEM.into());
                    lines.push(EMPTY_SIM.into());
                    lines.push(EMPTY_APN.into());
                } else {
                    lines.push(self.snap.operator_name.clone());
                    if !self.network_name.is_empty() {
                        lines.push(self.network_name.clone());
                    }
                }
            }
            View::Apn => {
                if !self.has_apn_rows() {
                    lines.push(EMPTY_APN.into());
                }
            }
            View::Edit => {}
        }
        lines.join("\n")
    }

    #[cfg(test)]
    fn tap_hit(&mut self, hit: Hit) -> Effect {
        let plan = self.prefix_plan();
        self.zones.clear();
        let mut y = 0.0;
        let mut at = None;
        for item in &plan {
            if let Some(h) = item.hit {
                if h == hit {
                    at = Some(y + item.h * 0.5);
                }
                self.zones.push(Zone {
                    y0: y,
                    y1: y + item.h,
                    hit: h,
                });
            }
            y += item.h;
        }
        let Some(y) = at else {
            return Effect::None;
        };
        self.on_tap(12.0, y)
    }

    fn draw_mobile(&mut self, c: &mut crate::widgets::Canvas) -> f32 {
        let plan = self.prefix_plan();
        let present = self.snap.present;
        let operator = fit_row_text(&disp(&self.snap.operator_name));
        let network = if self.network_name.is_empty() {
            None
        } else {
            Some(fit_row_text(&self.network_name))
        };
        let tech = disp(&self.snap.access_tech);
        let reg = disp(&self.snap.registration);
        let signal = format!("{}%", self.snap.signal_percent.min(100));
        let bars = crate::modem::signal_bars(self.snap.signal_percent);
        let sim_state = if self.snap.sim_state.is_empty() {
            if self.snap.sim_present {
                "Готова".into()
            } else {
                "Нет SIM".into()
            }
        } else {
            self.snap.sim_state.clone()
        };
        let sim_op = fit_row_text(&disp(&self.snap.sim_operator));
        let iccid = disp_id(&self.snap.iccid_masked);
        let imsi = disp_id(&self.snap.imsi_masked);
        let imei = disp_id(&self.snap.imei_masked);
        let err = self.snap.error.clone();
        let nm_err = self.nm_error.clone();
        let status = self.status.clone();
        let empty = self.fixture == Fixture::Empty;

        self.zones.clear();
        let mut y = 0.0;
        for item in &plan {
            self.paint_plan(c, y, item);
            if let Some(hit) = item.hit {
                self.zones.push(Zone {
                    y0: y,
                    y1: y + item.h,
                    hit,
                });
            }
            y += item.h;
        }
        if empty {
            y += c.empty(y, EMPTY_MODEM);
            y += c.empty(y, EMPTY_SIM);
            y += c.empty(y, EMPTY_APN);
            return y + 24.0;
        }
        if !present {
            y += c.empty(y, "Модем не найден");
        } else {
            y += c.section(y, "Сеть");
            y += c.kv(y, "Оператор", &operator);
            if let Some(net) = &network {
                y += c.kv(y, "Имя сети", net);
            }
            y += c.kv(y, "Технология", &tech);
            y += c.kv(y, "Регистрация", &reg);
            y += c.kv(y, "Сигнал", &signal);
            y += paint_bars(c, y, bars);
            y += c.section(y, "SIM");
            y += c.kv(y, "Состояние", &sim_state);
            y += c.kv(y, "Оператор", &sim_op);
            y += c.kv(y, "ICCID", &iccid);
            y += c.kv(y, "IMSI", &imsi);
            y += c.kv(y, "IMEI", &imei);
        }
        y = paint_note(c, y, &err);
        if nm_err != err {
            y = paint_note(c, y, &nm_err);
        }
        if status != err && status != nm_err {
            y = paint_note(c, y, &status);
        }
        y = self.zone_row(c, y, "Точки доступа (APN)", None, None, true, Hit::OpenApn);
        y + 24.0
    }

    fn draw_apn(&mut self, c: &mut crate::widgets::Canvas) -> f32 {
        let mut titles = Vec::new();
        let mut subs = Vec::new();
        let mut trails = Vec::new();
        let mut hits = Vec::new();
        for (i, p) in self.nm_profiles.iter().enumerate() {
            let title = if p.id.is_empty() {
                p.apn.clone()
            } else {
                p.id.clone()
            };
            titles.push(if title.is_empty() {
                "Без имени".into()
            } else {
                title
            });
            subs.push(p.apn.clone());
            trails.push(ip_label(&p.ip_type));
            hits.push(Some(Hit::OpenNm(i)));
        }
        let seen: Vec<String> = self.nm_profiles.iter().map(|p| p.apn.clone()).collect();
        for apn in &self.snap.apns {
            if apn.apn.is_empty() || seen.iter().any(|s| s == &apn.apn) {
                continue;
            }
            let title = if apn.name.is_empty() {
                apn.apn.clone()
            } else {
                apn.name.clone()
            };
            titles.push(title);
            subs.push(apn.apn.clone());
            trails.push(ip_label(&apn.ip_type));
            hits.push(None);
        }
        let mut y = 0.0;
        if titles.is_empty() {
            y += c.empty(y, EMPTY_APN);
        }
        for i in 0..titles.len() {
            let sub = if subs[i].is_empty() {
                None
            } else {
                Some(subs[i].as_str())
            };
            let trail = if trails[i].is_empty() {
                None
            } else {
                Some(trails[i].as_str())
            };
            let row = Row {
                icon_bg: crate::theme::TEAL,
                glyph: crate::theme::CELL,
                title: &titles[i],
                subtitle: sub,
                trailing: trail,
                chevron: hits[i].is_some(),
            };
            let y0 = y;
            c.row(y, &row);
            let h = row_height(sub.is_some());
            if let Some(hit) = hits[i] {
                self.zones.push(Zone {
                    y0,
                    y1: y0 + h,
                    hit,
                });
            }
            y += h;
        }
        y = self.zone_button(c, y, "Добавить", BtnKind::Primary, Hit::Add);
        let status = self.status.clone();
        y = paint_note(c, y, &status);
        y + 24.0
    }

    fn draw_edit(&mut self, c: &mut crate::widgets::Canvas) -> f32 {
        let name = self.shown(Field::Name, false);
        let apn = self.shown(Field::Apn, false);
        let user = self.shown(Field::User, false);
        let pass = self.shown(Field::Pass, true);
        let focus = self.focus;
        let ip = self.edit_ip.clone();
        let status = self.status.clone();
        let mut y = 0.0;
        y = self.zone_field(c, y, "Имя", &name, focus == Some(Field::Name), Field::Name);
        y = self.zone_field(c, y, "APN", &apn, focus == Some(Field::Apn), Field::Apn);
        y = self.zone_field(
            c,
            y,
            "Имя пользователя",
            &user,
            focus == Some(Field::User),
            Field::User,
        );
        y = self.zone_field(
            c,
            y,
            "Пароль",
            &pass,
            focus == Some(Field::Pass),
            Field::Pass,
        );
        y += c.section(y, "Тип IP");
        for (token, label) in [("ipv4", "IPv4"), ("ipv6", "IPv6"), ("ipv4v6", "IPv4 и IPv6")] {
            let mark = if ip == token { Some("\u{2713}") } else { None };
            y = self.zone_row(c, y, label, None, mark, false, Hit::Ip(token));
        }
        y = self.zone_button(c, y, "Сохранить", BtnKind::Primary, Hit::Save);
        y = paint_note(c, y, &status);
        y + 24.0
    }

    fn zone_row(
        &mut self,
        c: &mut crate::widgets::Canvas,
        y: f32,
        title: &str,
        sub: Option<&str>,
        trailing: Option<&str>,
        chevron: bool,
        hit: Hit,
    ) -> f32 {
        let row = Row {
            icon_bg: crate::theme::TEAL,
            glyph: if chevron { crate::theme::CELL } else { '\0' },
            title,
            subtitle: sub,
            trailing,
            chevron,
        };
        let y0 = y;
        c.row(y, &row);
        let h = row_height(sub.is_some());
        self.zones.push(Zone {
            y0,
            y1: y0 + h,
            hit,
        });
        y0 + h
    }

    fn zone_field(
        &mut self,
        c: &mut crate::widgets::Canvas,
        y: f32,
        label: &str,
        value: &str,
        focused: bool,
        field: Field,
    ) -> f32 {
        let y0 = y;
        c.field(y, label, value, focused, false);
        self.zones.push(Zone {
            y0,
            y1: y0 + FIELD_H,
            hit: Hit::Focus(field),
        });
        y0 + FIELD_H
    }

    fn zone_button(
        &mut self,
        c: &mut crate::widgets::Canvas,
        y: f32,
        label: &str,
        kind: BtnKind,
        hit: Hit,
    ) -> f32 {
        let y0 = y;
        c.button(y, label, kind);
        self.zones.push(Zone {
            y0,
            y1: y0 + BTN_H,
            hit,
        });
        y0 + BTN_H
    }

    fn shown(&self, field: Field, secret: bool) -> String {
        let committed = match field {
            Field::Name => self.edit_id.as_str(),
            Field::Apn => self.edit_apn.as_str(),
            Field::User => self.edit_user.as_str(),
            Field::Pass => self.edit_pass.as_str(),
        };
        let pre = if self.focus == Some(field) {
            self.edit_preedit.as_str()
        } else {
            ""
        };
        let joined = ime::apply_preedit_visible(committed, pre, false);
        if secret {
            ime::mask_secret(&joined)
        } else {
            joined
        }
    }

    fn ask_data(&mut self) -> Effect {
        if self.fixture == Fixture::Empty {
            return Effect::None;
        }
        self.ask(Pending::Data(!self.wwan))
    }

    fn ask_roam(&mut self) -> Effect {
        if self.fixture == Fixture::Empty {
            return Effect::None;
        }
        self.ask(Pending::Roam(!self.roaming_on))
    }

    fn ask(&mut self, next: Pending) -> Effect {
        if self.pending == Some(next) {
            return Effect::None;
        }
        self.pending = Some(next);
        Effect::Dirty
    }

    fn accept_pending(&mut self) -> Effect {
        let Some(p) = self.pending.take() else {
            return Effect::None;
        };
        match p {
            Pending::Data(on) => self.apply_wwan(on),
            Pending::Roam(on) => self.apply_roam(on),
        }
    }

    fn dismiss_pending(&mut self) -> Effect {
        if self.pending.take().is_some() {
            Effect::Dirty
        } else {
            Effect::None
        }
    }

    /// demo не открывает шину. Иначе один раз `set_wwan` (внутри — только WwanEnabled, если mutations_allowed).
    fn apply_wwan(&mut self, on: bool) -> Effect {
        if self.memory_only() {
            self.wwan = on;
            self.snap.data_enabled = on;
            self.status.clear();
            return Effect::Dirty;
        }
        match set_wwan(on) {
            Ok(()) => {
                self.refresh();
                self.wwan = on;
                self.snap.data_enabled = on;
                self.status.clear();
            }
            Err(e) => {
                self.refresh();
                self.status = e;
            }
        }
        Effect::Dirty
    }

    /// demo не открывает шину. Иначе один раз `set_roaming` (home-only и ActivateConnection профиля).
    fn apply_roam(&mut self, on: bool) -> Effect {
        if self.memory_only() {
            self.roaming_on = on;
            let home_only = !on;
            if let Some(p) = self.nm_profiles.iter_mut().find(|p| p.active) {
                p.home_only = home_only;
            } else if let Some(p) = self.nm_profiles.first_mut() {
                p.home_only = home_only;
            }
            self.status.clear();
            return Effect::Dirty;
        }
        match set_roaming(on) {
            Ok(()) => {
                self.refresh();
                self.roaming_on = on;
                self.status.clear();
            }
            Err(e) => {
                self.refresh();
                self.status = e;
            }
        }
        Effect::Dirty
    }

    fn open_profile(&mut self, profile: &GsmProfile) -> Effect {
        self.wipe_secret();
        self.edit_path = profile.path.clone();
        self.edit_id = profile.id.clone();
        self.edit_apn = profile.apn.clone();
        self.edit_user = profile.username.clone();
        self.edit_ip = if profile.ip_type == "ipv4" || profile.ip_type == "ipv6" {
            profile.ip_type.clone()
        } else {
            "ipv4v6".into()
        };
        self.focus = None;
        self.status.clear();
        self.view = View::Edit;
        Effect::Dirty
    }

    fn save(&mut self) -> Effect {
        self.commit_preedit();
        let apn = self.edit_apn.trim().to_string();
        if apn.is_empty() {
            self.status = "Укажите APN".into();
            return Effect::Dirty;
        }
        let id = {
            let t = self.edit_id.trim();
            if t.is_empty() {
                apn.clone()
            } else {
                t.to_string()
            }
        };
        let mut draft = ApnWrite {
            path: self.edit_path.clone(),
            id,
            apn,
            username: self.edit_user.trim().to_string(),
            password: std::mem::take(&mut self.edit_pass),
            ip_type: normalize_ip(&self.edit_ip),
            home_only: !self.roaming_on,
        };
        let result = if self.memory_only() {
            self.apply_memory_profile(&draft);
            Ok(())
        } else {
            upsert_apn(&draft)
        };
        match result {
            Ok(()) => {
                if !self.memory_only() {
                    self.refresh();
                }
                self.view = View::Apn;
                self.focus = None;
                self.edit_preedit.clear();
                self.status.clear();
            }
            Err(e) => {
                self.status = redact_apn_error(e, &draft.password);
                self.edit_pass = std::mem::take(&mut draft.password);
            }
        }
        Effect::Dirty
    }

    fn apply_memory_profile(&mut self, draft: &ApnWrite) {
        let ip = normalize_ip(&draft.ip_type);
        let id = if draft.id.trim().is_empty() {
            draft.apn.trim().to_string()
        } else {
            draft.id.trim().to_string()
        };
        let apn = draft.apn.trim().to_string();
        let user = draft.username.trim().to_string();
        if let Some(p) = self
            .nm_profiles
            .iter_mut()
            .find(|p| (!draft.path.is_empty() && p.path == draft.path) || p.id == id)
        {
            p.id = id.clone();
            p.apn = apn.clone();
            p.username = user;
            p.ip_type = ip.clone();
            p.home_only = draft.home_only;
        } else {
            self.nm_profiles.push(GsmProfile {
                path: format!("demo:{id}"),
                id: id.clone(),
                apn: apn.clone(),
                username: user,
                ip_type: ip.clone(),
                home_only: draft.home_only,
                active: self.wwan,
            });
        }
        if let Some(row) = self.snap.apns.iter_mut().find(|a| a.apn == apn) {
            row.name = id;
            row.ip_type = ip;
        } else {
            self.snap.apns.push(Apn {
                name: id,
                apn,
                ip_type: ip,
            });
        }
    }

    fn commit_preedit(&mut self) {
        if self.focus.is_none() || self.edit_preedit.is_empty() {
            self.edit_preedit.clear();
            return;
        }
        let mut pre = std::mem::take(&mut self.edit_preedit);
        match self.focus {
            Some(Field::Name) => ime::apply_commit(&mut self.edit_id, &pre),
            Some(Field::Apn) => ime::apply_commit(&mut self.edit_apn, &pre),
            Some(Field::User) => ime::apply_commit(&mut self.edit_user, &pre),
            Some(Field::Pass) => ime::apply_commit(&mut self.edit_pass, &pre),
            None => {}
        }
        wipe(&mut pre);
    }

    fn focus_buf(&mut self) -> Option<&mut String> {
        match self.focus {
            Some(Field::Name) => Some(&mut self.edit_id),
            Some(Field::Apn) => Some(&mut self.edit_apn),
            Some(Field::User) => Some(&mut self.edit_user),
            Some(Field::Pass) => Some(&mut self.edit_pass),
            None => None,
        }
    }

    /// Открытая правка показывает текущую точку. Пароль в поле не копируется.
    fn prefill_edit(&mut self) {
        let Some(profile) = self
            .nm_profiles
            .iter()
            .find(|p| p.active)
            .or_else(|| self.nm_profiles.first())
            .cloned()
        else {
            return;
        };
        self.edit_path = profile.path;
        self.edit_id = profile.id;
        self.edit_apn = profile.apn;
        self.edit_user = profile.username;
        self.edit_ip = normalize_ip(&profile.ip_type);
    }

    fn clear_form(&mut self) {
        self.edit_path.clear();
        self.edit_id.clear();
        self.edit_apn.clear();
        self.edit_user.clear();
        self.wipe_secret();
        self.edit_ip = "ipv4v6".into();
        self.focus = None;
    }

    fn wipe_secret(&mut self) {
        wipe(&mut self.edit_pass);
        wipe(&mut self.edit_preedit);
    }
}

impl Drop for MobilePage {
    fn drop(&mut self) {
        self.wipe_secret();
    }
}

fn disp(s: &str) -> String {
    if s.is_empty() {
        "—".into()
    } else {
        s.to_string()
    }
}

fn disp_id(s: &str) -> String {
    if s.is_empty() || s == "недоступно" {
        "—".into()
    } else {
        s.to_string()
    }
}

fn ip_label(ip: &str) -> String {
    match ip {
        "ipv4" => "IPv4".into(),
        "ipv6" => "IPv6".into(),
        "ipv4v6" => "IPv4 и IPv6".into(),
        other => other.to_string(),
    }
}

fn normalize_ip(ip: &str) -> String {
    match ip.trim() {
        "ipv4" | "ipv6" | "ipv4v6" => ip.trim().to_string(),
        _ => "ipv4v6".into(),
    }
}

const ASK_H: f32 = 96.0;
const EMPTY_MODEM: &str = "Модема нет";
const EMPTY_SIM: &str = "SIM не вставлена";
const EMPTY_APN: &str = "Нет точек доступа";
const LONG_OPERATOR: &str =
    "Открытое акционерное общество дальней связи и мобильного интернета северного края";
const LONG_NETWORK: &str =
    "Публичная сеть передачи данных с длинным именем оператора для проверки обрезки края экрана";

/// Верхняя оценка глифа 14 dp. С масштабом шрифта значение только шире, ряд не вылезает за кадр.
const GLYPH_DP: f32 = 14.0;
const KEY_GLYPHS: f32 = 10.0;
const KEY_GAP: f32 = 12.0;

fn row_glyph() -> f32 {
    GLYPH_DP * crate::theme::font_scale()
}

/// Значение ряда с «…», чтобы ключ и значение вместе были короче логического кадра.
fn fit_row_text(text: &str) -> String {
    let frame = crate::theme::dump_logical().0;
    let glyph = row_glyph();
    let inner = (frame - 2.0 * PAD).max(0.0);
    let reserve = KEY_GLYPHS * glyph + KEY_GAP;
    let max_w = (inner - reserve).max(glyph);
    let max_chars = (max_w / glyph).floor().max(1.0) as usize;
    ellipsize_chars(text, max_chars)
}

/// Ширина ряда после обрезки: поля, ключ, зазор и значение.
#[cfg(test)]
fn laid_row_width(text: &str) -> f32 {
    let glyph = row_glyph();
    let fitted = fit_row_text(text);
    2.0 * PAD + KEY_GLYPHS * glyph + KEY_GAP + fitted.chars().count() as f32 * glyph
}

fn ellipsize_chars(text: &str, max_chars: usize) -> String {
    let max_chars = max_chars.max(1);
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars - 1;
    let mut out: String = text.chars().take(keep).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('\u{2026}');
    out
}

fn ask_copy(p: Pending) -> (&'static str, &'static str) {
    match p {
        Pending::Data(true) => ("Включить мобильные данные?", "Включить"),
        Pending::Data(false) => (
            "Выключить мобильные данные? Звонки и SMS останутся.",
            "Выключить",
        ),
        Pending::Roam(true) => ("Включить передачу данных в роуминге?", "Включить"),
        Pending::Roam(false) => ("Выключить передачу данных в роуминге?", "Выключить"),
    }
}

fn paint_note(c: &mut crate::widgets::Canvas, y: f32, text: &str) -> f32 {
    if text.is_empty() {
        return y;
    }
    y + c.paragraph(y, text)
}

/// Четыре столбика. Зажжённые — theme::PRIMARY, остальные — theme::TILE_OFF.
fn paint_bars(c: &mut crate::widgets::Canvas, content_y: f32, level: u8) -> f32 {
    const H: f32 = 40.0;
    let vy = content_y - c.scroll + HEADER_H;
    if vy + H > HEADER_H && vy < c.vh {
        let p = crate::theme::PRIMARY;
        let o = crate::theme::live(crate::theme::TILE_OFF);
        let on = n9_gfx::Color::rgba(p[0], p[1], p[2], 255);
        let off = n9_gfx::Color::rgba(o[0], o[1], o[2], 255);
        let base = vy + H - 6.0;
        let level = level.min(4) as usize;
        for i in 0..4 {
            let bh = 10.0 + i as f32 * 6.0;
            let x = PAD + i as f32 * 14.0;
            let color = if i < level { on } else { off };
            c.cv.rect(n9_gfx::Rect::new(x, base - bh, 8.0, bh), color);
        }
    }
    H
}

fn wipe(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    for b in &mut bytes {
        *b = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_summary_back_and_keyboard() {
        let mut p = MobilePage::demo();
        assert_eq!(p.summary(), "N9");
        assert_eq!(p.title(), "Мобильная сеть");
        assert!(!p.on_back());
        assert!(!p.wants_keyboard());
        assert!(!p.keyboard_secret());
        assert_eq!(p.snap.signal_percent, 72);
        assert_eq!(p.snap.access_tech, "LTE");
        assert_eq!(p.snap.registration, "зарегистрирован");
        assert!(p.snap.sim_present);
        assert_eq!(p.snap.sim_state, "Готова");
        assert!(p.wwan);
        assert!(!p.roaming_on);
        assert_eq!(p.nm_profiles[0].apn, "internet");
        assert_eq!(p.nm_profiles[0].ip_type, "ipv4v6");
        assert!(p.snap.iccid_masked.contains('•'));
        assert!(!p.snap.iccid_masked.contains("8900"));

        p.show("no-such");
        assert_eq!(p.title(), "Мобильная сеть");
        p.show("apn");
        assert_eq!(p.title(), "Точки доступа");
        assert!(p.on_back());
        assert_eq!(p.title(), "Мобильная сеть");

        p.show("apn-edit");
        assert_eq!(p.title(), "Точка доступа");
        assert!(!p.wants_keyboard());
        p.focus = Some(Field::Pass);
        assert!(p.wants_keyboard());
        assert!(!p.keyboard_secret());
        p.edit_pass = "secret-pass".into();
        assert!(p.on_back());
        assert!(p.edit_pass.is_empty());
        assert_eq!(p.title(), "Точки доступа");
        assert!(p.on_back());
        assert!(!p.on_back());
    }

    #[test]
    fn keyboard_edits_focused_field_only() {
        let mut p = MobilePage::demo();
        p.commit_text("нет");
        assert!(p.edit_id.is_empty());
        p.show("apn-edit");
        assert_eq!(p.edit_id, "internet");
        assert_eq!(p.edit_apn, "internet");
        assert!(p.edit_pass.is_empty());
        p.edit_id.clear();
        p.focus = Some(Field::Name);
        p.commit_text("ab");
        p.preedit_text("c");
        assert_eq!(p.shown(Field::Name, false), "abc");
        p.delete_surrounding(1, 0);
        assert_eq!(p.edit_id, "a");
        assert!(p.edit_preedit.is_empty());
        p.focus = Some(Field::Pass);
        p.commit_text("secret-pass");
        assert_eq!(p.shown(Field::Pass, true), ime::mask_secret("secret-pass"));
        assert!(!p.keyboard_secret());
    }

    #[test]
    fn demo_save_does_not_leak_password() {
        let mut p = MobilePage::demo();
        p.view = View::Edit;
        p.focus = Some(Field::Apn);
        p.edit_pass = "secret-pass".into();
        p.edit_apn = "  ".into();
        let _ = p.save();
        assert_eq!(p.status, "Укажите APN");
        assert!(!p.status.contains("secret-pass"));
        assert_eq!(p.edit_pass, "secret-pass");

        p.edit_id = "MMS".into();
        p.edit_apn = "mms".into();
        p.edit_user = "user".into();
        p.edit_ip = "ipv4".into();
        let _ = p.save();
        assert_eq!(p.view, View::Apn);
        assert!(p.edit_pass.is_empty());
        assert!(p.status.is_empty());
        let saved = p.nm_profiles.iter().find(|g| g.id == "MMS").unwrap();
        assert_eq!(saved.apn, "mms");
        assert_eq!(saved.ip_type, "ipv4");
        assert_eq!(saved.username, "user");
        assert!(saved.home_only);
        assert!(!format!("{saved:?}").contains("secret-pass"));
    }

    #[test]
    fn toggles_change_summary_in_memory() {
        let mut p = MobilePage::demo();
        assert!(p.memory_only());
        assert_eq!(p.tap_hit(Hit::Data), Effect::Dirty);
        assert!(p.wwan);
        assert_eq!(p.tap_hit(Hit::Accept), Effect::Dirty);
        assert!(!p.wwan);
        assert_eq!(p.summary(), "Данные выключены");
        assert_eq!(p.tap_hit(Hit::Roam), Effect::Dirty);
        assert!(!p.roaming_on);
        assert_eq!(p.tap_hit(Hit::Accept), Effect::Dirty);
        assert!(p.roaming_on);
        assert!(!p.nm_profiles[0].home_only);
        p.snap.sim_present = false;
        assert_eq!(p.summary(), "Нет SIM");
    }

    #[test]
    fn tap_asks_before_wwan_and_cancel_keeps_flag() {
        let mut p = MobilePage::demo();
        assert!(p.demo);
        assert!(p.memory_only());
        assert!(p.wwan);
        assert_eq!(p.tap_hit(Hit::Data), Effect::Dirty);
        assert!(p.wwan);
        assert_eq!(p.pending, Some(Pending::Data(false)));
        assert_eq!(p.tap_hit(Hit::Data), Effect::None);
        assert_eq!(p.pending, Some(Pending::Data(false)));
        assert!(p.wwan);
        assert!(p.on_back());
        assert!(p.pending.is_none());
        assert!(p.wwan);
        assert!(!p.on_back());

        assert_eq!(p.tap_hit(Hit::Data), Effect::Dirty);
        assert_eq!(p.tap_hit(Hit::Cancel), Effect::Dirty);
        assert!(p.wwan);
        assert!(p.pending.is_none());

        assert_eq!(p.tap_hit(Hit::Data), Effect::Dirty);
        let text = p.preview();
        assert!(text.contains("Выключить мобильные данные? Звонки и SMS останутся."));
        assert!(text.lines().any(|l| l == "Выключить"));
        assert!(text.lines().any(|l| l == "Отмена"));
        assert_eq!(p.tap_hit(Hit::Accept), Effect::Dirty);
        assert!(!p.wwan);
        assert!(p.pending.is_none());

        assert_eq!(p.tap_hit(Hit::Data), Effect::Dirty);
        assert_eq!(p.pending, Some(Pending::Data(true)));
        assert!(p.preview().contains("Включить мобильные данные?"));
        assert_eq!(p.tap_hit(Hit::Cancel), Effect::Dirty);
        assert!(!p.wwan);

        assert!(!p.roaming_on);
        assert_eq!(p.tap_hit(Hit::Roam), Effect::Dirty);
        assert!(!p.roaming_on);
        assert!(p.preview().contains("Включить передачу данных в роуминге?"));
        assert_eq!(p.tap_hit(Hit::Cancel), Effect::Dirty);
        assert!(!p.roaming_on);
        assert!(p.nm_profiles[0].home_only);
        assert_eq!(p.tap_hit(Hit::Roam), Effect::Dirty);
        assert_eq!(p.tap_hit(Hit::Accept), Effect::Dirty);
        assert!(p.roaming_on);
        assert_eq!(p.tap_hit(Hit::Roam), Effect::Dirty);
        assert!(p.preview().contains("Выключить передачу данных в роуминге?"));
        assert_eq!(p.tap_hit(Hit::Cancel), Effect::Dirty);
        assert!(p.roaming_on);
    }

    #[test]
    fn empty_and_long_views_and_confirm_frames() {
        let mut p = MobilePage::demo();
        p.show("mobile-empty");
        let text = p.preview();
        assert!(text.contains("Модема нет"));
        assert!(text.contains("SIM не вставлена"));
        assert!(text.contains("Нет точек доступа"));
        assert!(!text.contains("недоступно"));
        assert!(!text.contains("отключено"));
        assert!(!text.contains("только просмотр"));
        let wwan = p.wwan;
        assert_eq!(p.tap_hit(Hit::Data), Effect::None);
        assert_eq!(p.tap_hit(Hit::Roam), Effect::None);
        assert_eq!(p.wwan, wwan);
        assert!(p.pending.is_none());

        p.show("apn-empty");
        assert_eq!(p.title(), "Точки доступа");
        let apn = p.preview();
        assert!(apn.contains("Нет точек доступа"));
        assert!(!apn.contains("только просмотр"));
        assert!(!apn.contains("недоступно"));
        assert!(p.nm_profiles.is_empty());
        assert!(p.snap.apns.is_empty());

        p.show("mobile-long");
        assert!(p.snap.operator_name.chars().count() >= 70);
        assert!(p.snap.sim_operator.chars().count() >= 70);
        assert!(p.network_name.chars().count() >= 70);
        assert!(p.snap.sim_present);
        assert_eq!(p.snap.sim_state, "Готова");
        assert_eq!(p.snap.signal_percent, 72);
        assert_eq!(p.nm_profiles[0].apn, "internet");
        assert!(p.snap.imei_masked.contains('•'));
        assert!(!p.snap.imei_masked.contains("123456789012345"));
        let check = |raw: &str| {
            let fitted = fit_row_text(raw);
            assert!(fitted.contains('\u{2026}'));
            assert!(fitted.chars().count() < raw.chars().count());
            assert!(laid_row_width(raw) < crate::theme::dump_logical().0);
        };
        check(&p.snap.operator_name);
        check(&p.network_name);
        assert_eq!(fit_row_text("N9"), "N9");

        p.show("mobile");
        assert_eq!(p.snap.operator_name, "N9");
        assert_eq!(p.snap.sim_operator, "N9");
        assert!(p.network_name.is_empty());
        assert!(p.snap.sim_present);
        assert_eq!(p.snap.signal_percent, 72);
        assert!(p.snap.imei_masked.contains('•'));
        assert_eq!(p.nm_profiles[0].apn, "internet");

        p.show("mobile-confirm");
        assert!(p.wwan);
        assert_eq!(p.pending, Some(Pending::Data(false)));
        let q = p.preview();
        assert!(q.contains("Выключить мобильные данные? Звонки и SMS останутся."));
        assert!(q.lines().any(|l| l == "Выключить"));
        assert!(q.lines().any(|l| l == "Отмена"));
        p.show("mobile-confirm-roam");
        assert!(!p.roaming_on);
        assert_eq!(p.pending, Some(Pending::Roam(true)));
        let q = p.preview();
        assert!(q.contains("Включить передачу данных в роуминге?"));
        assert!(q.lines().any(|l| l == "Включить"));
        assert!(q.lines().any(|l| l == "Отмена"));
    }
}
