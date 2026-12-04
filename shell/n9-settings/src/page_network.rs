//! Сеть и интернет: Wi‑Fi и точка доступа. Мобильная сеть — `MobilePage`.
//! Пароль на экран не выводится: только точки.

use std::sync::{Arc, Mutex};

use crate::ime;
use crate::nav::Effect;
use crate::nm::{sort_aps, Ap, NmClient, NmSnapshot};
use crate::theme::{self, BLUE2, CELL, ORANGE, SIGNAL, TEAL, WIFI, WIFI_LOCK};
use crate::widgets::{self, BtnKind, Canvas, Row};
use n9_gfx::{Color, Rect, TextStyle};

const DEMO_SCAN: &str = "Демо: поиск недоступен";
const DEMO_CONNECT: &str = "Демо: сеть не менялась";
const BUSY: &str = "Обновление…";
const DEMO_PSK: &str = "n9osdemo";
const PSK_SHORT: &str = "Пароль короче 8 символов";
const SSID_EMPTY: &str = "Введите имя сети";
const NO_NETS: &str = "Сетей нет";
const HOT_OFF: &str = "Точка доступа выключена";
/// Зона шеврона «свойства», dp. Не высота экрана: список бьётся по y контента.
const INFO_W: f32 = 56.0;
/// Левый край подписи ряда — как у виджетов (TEXT_X).
const ROW_TEXT_X: f32 = 72.0;
const LONG_RU_SSID: &str =
    "Беспроводная сеть с чрезвычайно длинным русским именем для проверки обрезки подписи в списке";
const LONG_HEX_BSSID: &str = "AA:BB:CC:DD:EE:FF:01:23:45:67:89:AB:CD:EF:10:32:54:76:98:BA";

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Hub,
    Wifi,
    Detail,
    Password,
    Hotspot,
    Props,
    Mobile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HotFocus {
    None,
    Ssid,
    Psk,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Scan,
    Connect,
    Forget,
    HotspotStart,
    HotspotStop,
}

struct Job {
    kind: JobKind,
    ssid: String,
    result: Option<Result<(), String>>,
}

#[derive(Clone)]
enum HitKind {
    Wifi,
    OpenWifi,
    OpenMobile,
    OpenHotspot,
    Scan,
    Ap(String),
    Props(String),
    AskForget,
    DoForget,
    Connect,
    Cancel,
    HotspotToggle,
    FocusSsid,
    FocusPsk,
}

struct Hit {
    y0: f32,
    y1: f32,
    x0: f32,
    x1: f32,
    kind: HitKind,
}

pub struct NetworkPage {
    demo: bool,
    nm: NmClient,
    mobile: crate::page_mobile::MobilePage,
    nm_snap: NmSnapshot,
    view: View,
    detail: String,
    password: String,
    preedit: String,
    status: String,
    confirm: bool,
    hotspot_on: bool,
    hot_ssid: String,
    hot_psk: String,
    hot_focus: HotFocus,
    /// Кадр wifi-long / wifi-empty / hotspot-empty подменил снимок. Классический show его вернёт.
    override_snap: bool,
    job: Arc<Mutex<Option<Job>>>,
    hits: Vec<Hit>,
}

impl NetworkPage {
    pub fn demo() -> Self {
        Self::new(
            true,
            NmClient::offline(),
            crate::page_mobile::MobilePage::demo(),
            demo_nm(),
        )
    }

    pub fn live() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::demo();
        }
        let nm = NmClient::connect();
        let mobile = crate::page_mobile::MobilePage::live();
        let mut page = Self::new(false, nm, mobile, NmSnapshot::default());
        page.refresh();
        page
    }

    pub fn show(&mut self, view: &str) {
        if matches!(
            view,
            "mobile"
                | "apn"
                | "apn-edit"
                | "mobile-long"
                | "mobile-empty"
                | "apn-empty"
                | "mobile-confirm"
                | "mobile-confirm-roam"
        ) {
            self.prepare_view(View::Mobile);
            self.view = View::Mobile;
            self.mobile.show(view);
            return;
        }
        let Some(next) = view_from(view) else { return };
        self.prepare_view(next);
        self.view = next;
        if classic_show(view) {
            self.restore_classic_if_needed();
        }
        match view {
            "wifi-saved" => self.detail = "n9-home".into(),
            "password" => {
                self.detail = "n9-home".into();
                self.wipe_wifi_secret();
            }
            "props" => {
                let known = self.nm_snap.aps.iter().any(|a| a.ssid == self.detail);
                if self.detail.is_empty() || !known {
                    self.detail = self
                        .nm_snap
                        .aps
                        .iter()
                        .find(|a| a.active)
                        .map(|a| a.ssid.clone())
                        .unwrap_or_else(|| "n9-home".into());
                }
            }
            "hotspot" => self.hot_focus = HotFocus::None,
            "wifi-long" => self.load_wifi_long(),
            "wifi-empty" => self.load_wifi_empty(),
            "hotspot-empty" => self.load_hotspot_empty(),
            _ => {}
        }
    }

    pub fn title(&self) -> String {
        match self.view {
            View::Hub => "Сеть и интернет".into(),
            View::Wifi => "Wi‑Fi".into(),
            View::Hotspot => "Точка доступа".into(),
            View::Mobile => self.mobile.title(),
            View::Detail | View::Props | View::Password => {
                if self.detail.is_empty() {
                    match self.view {
                        View::Props => "Свойства".into(),
                        View::Password => "Пароль".into(),
                        _ => "Wi‑Fi".into(),
                    }
                } else {
                    self.detail.clone()
                }
            }
        }
    }

    /// password→wifi (секрет стирается), props/detail→wifi, wifi и hotspot→hub.
    /// В mobile сначала `MobilePage::on_back`; false — назад на хаб, не закрывая раздел.
    pub fn on_back(&mut self) -> bool {
        if matches!(self.view, View::Detail | View::Props) && self.confirm {
            self.confirm = false;
            return true;
        }
        match self.view {
            View::Password => {
                self.wipe_wifi_secret();
                self.status.clear();
                self.view = View::Wifi;
                true
            }
            View::Hotspot => {
                self.wipe_hot_secret();
                self.status.clear();
                self.view = View::Hub;
                true
            }
            View::Props | View::Detail => {
                self.confirm = false;
                self.view = View::Wifi;
                true
            }
            View::Wifi => {
                self.confirm = false;
                self.view = View::Hub;
                true
            }
            View::Mobile => {
                if self.mobile.on_back() {
                    true
                } else {
                    self.view = View::Hub;
                    true
                }
            }
            View::Hub => false,
        }
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        if self.view == View::Mobile {
            self.hits.clear();
            return self.mobile.draw(c);
        }
        let nm = self.nm_snap.clone();
        let status = self.status.clone();
        let detail = self.detail.clone();
        let shown_pw = shown_secret(&self.password, &self.preedit);
        let hot_ssid = self.shown_hot_ssid();
        let hot_psk = self.shown_hot_psk();
        let confirm = self.confirm;
        let view = self.view;
        let hot_on = self.hotspot_on;
        let focus = self.hot_focus;
        let mobile_sub = if view == View::Hub {
            self.mobile.summary()
        } else {
            String::new()
        };
        self.hits.clear();
        match view {
            View::Hub => self.draw_hub(c, &nm, &status, &mobile_sub),
            View::Wifi => self.draw_wifi(c, &nm, &status),
            View::Detail => self.draw_detail(c, &nm, &status, &detail, confirm),
            View::Password => self.draw_password(c, &nm.error, &status, &detail, &shown_pw),
            View::Hotspot => self.draw_hotspot(c, &status, &hot_ssid, &hot_psk, hot_on, focus),
            View::Props => self.draw_props(c, &nm, &status, &detail, confirm),
            View::Mobile => 0.0,
        }
    }

    pub fn on_press(&mut self, x: f32, y: f32) -> bool {
        if self.view == View::Mobile {
            self.mobile.on_press(x, y)
        } else {
            false
        }
    }

    pub fn on_drag(&mut self, x: f32, y: f32) {
        if self.view == View::Mobile {
            self.mobile.on_drag(x, y);
        }
    }

    pub fn on_release(&mut self) {
        if self.view == View::Mobile {
            self.mobile.on_release();
        }
    }

    pub fn on_tap(&mut self, x: f32, content_y: f32) -> Effect {
        if self.view == View::Mobile {
            return self.mobile.on_tap(x, content_y);
        }
        let Some(kind) = self.hit_at(x, content_y) else {
            return Effect::None;
        };
        match kind {
            HitKind::Wifi => self.toggle_wifi(),
            HitKind::OpenWifi => {
                self.confirm = false;
                self.view = View::Wifi;
                Effect::Dirty
            }
            HitKind::OpenMobile => {
                self.prepare_view(View::Mobile);
                self.view = View::Mobile;
                self.mobile.show("mobile");
                Effect::Dirty
            }
            HitKind::OpenHotspot => {
                self.hot_focus = HotFocus::None;
                self.confirm = false;
                self.view = View::Hotspot;
                Effect::Dirty
            }
            HitKind::Scan => self.start_scan(),
            HitKind::Ap(ssid) => self.open_ap(ssid),
            HitKind::Props(ssid) => self.open_props(ssid),
            HitKind::AskForget => {
                self.confirm = true;
                Effect::Dirty
            }
            HitKind::DoForget => self.start_forget(),
            HitKind::Connect => self.submit_password(),
            HitKind::Cancel => {
                self.on_back();
                Effect::Dirty
            }
            HitKind::HotspotToggle => self.toggle_hotspot(),
            HitKind::FocusSsid => {
                self.set_hot_focus(HotFocus::Ssid);
                Effect::Dirty
            }
            HitKind::FocusPsk => {
                self.set_hot_focus(HotFocus::Psk);
                Effect::Dirty
            }
        }
    }

    pub fn wants_keyboard(&self) -> bool {
        match self.view {
            View::Password => true,
            View::Hotspot => self.hot_focus != HotFocus::None,
            View::Mobile => self.mobile.wants_keyboard(),
            _ => false,
        }
    }

    /// Секрет только у пароля Wi‑Fi и пароля точки доступа (не у имени сети).
    pub fn keyboard_secret(&self) -> bool {
        match self.view {
            View::Password => true,
            View::Hotspot => self.hot_focus == HotFocus::Psk,
            View::Mobile => self.mobile.keyboard_secret(),
            _ => false,
        }
    }

    pub fn commit_text(&mut self, text: &str) {
        if self.view == View::Mobile {
            self.mobile.commit_text(text);
            return;
        }
        if !self.wants_keyboard() {
            return;
        }
        match self.view {
            View::Password => ime::apply_commit(&mut self.password, text),
            View::Hotspot => match self.hot_focus {
                HotFocus::Ssid => ime::apply_commit(&mut self.hot_ssid, text),
                HotFocus::Psk => ime::apply_commit(&mut self.hot_psk, text),
                HotFocus::None => return,
            },
            _ => return,
        }
        wipe(&mut self.preedit);
    }

    pub fn preedit_text(&mut self, text: &str) {
        if self.view == View::Mobile {
            self.mobile.preedit_text(text);
            return;
        }
        if !self.wants_keyboard() {
            return;
        }
        if self.keyboard_secret() {
            wipe(&mut self.preedit);
        }
        self.preedit = text.to_string();
    }

    pub fn delete_surrounding(&mut self, before: usize, after: usize) {
        if self.view == View::Mobile {
            self.mobile.delete_surrounding(before, after);
            return;
        }
        if !self.wants_keyboard() {
            return;
        }
        match self.view {
            View::Password => ime::apply_delete(&mut self.password, before, after),
            View::Hotspot => match self.hot_focus {
                HotFocus::Ssid => ime::apply_delete(&mut self.hot_ssid, before, after),
                HotFocus::Psk => ime::apply_delete(&mut self.hot_psk, before, after),
                HotFocus::None => {}
            },
            _ => {}
        }
    }

    /// Короткая строка домашнего списка: активный SSID, «Wi‑Fi выключен» или «Wi‑Fi включён».
    pub fn summary(&self) -> String {
        hub_summary(&self.nm_snap)
    }

    pub fn refresh(&mut self) {
        let mut force_hot = None;
        if let Some((kind, res)) = self.take_job() {
            force_hot = self.apply_job(kind, res);
        }
        if !self.memory_only() {
            self.nm_snap = self.nm.snapshot();
            if let Some(on) = force_hot {
                self.hotspot_on = on;
            } else if !self.job_busy() {
                self.hotspot_on = self.nm_snap.hotspot;
            }
        }
        self.mobile.refresh();
    }

    fn new(
        demo: bool,
        nm: NmClient,
        mobile: crate::page_mobile::MobilePage,
        nm_snap: NmSnapshot,
    ) -> Self {
        Self {
            demo,
            nm,
            mobile,
            nm_snap,
            view: View::Hub,
            detail: String::new(),
            password: String::new(),
            preedit: String::new(),
            status: String::new(),
            confirm: false,
            hotspot_on: false,
            hot_ssid: "n9-hotspot".into(),
            hot_psk: if demo {
                DEMO_PSK.to_string()
            } else {
                String::new()
            },
            hot_focus: HotFocus::None,
            override_snap: false,
            job: Arc::new(Mutex::new(None)),
            hits: Vec::new(),
        }
    }

    fn restore_classic_if_needed(&mut self) {
        if !self.override_snap {
            return;
        }
        self.override_snap = false;
        if !self.demo {
            if self.status == HOT_OFF {
                self.status.clear();
            }
            return;
        }
        self.nm_snap = demo_nm();
        self.hotspot_on = false;
        self.hot_ssid = "n9-hotspot".into();
        wipe(&mut self.hot_psk);
        self.hot_psk = DEMO_PSK.into();
        self.hot_focus = HotFocus::None;
        self.status.clear();
        self.confirm = false;
    }

    fn load_wifi_long(&mut self) {
        self.override_snap = true;
        self.nm_snap.wifi_enabled = true;
        self.nm_snap.error.clear();
        self.nm_snap.aps = long_demo_aps();
        sort_aps(&mut self.nm_snap.aps);
        self.status.clear();
        self.confirm = false;
    }

    fn load_wifi_empty(&mut self) {
        self.override_snap = true;
        self.nm_snap.wifi_enabled = true;
        self.nm_snap.aps.clear();
        self.nm_snap.error.clear();
        self.nm_snap.ipv4.clear();
        self.status.clear();
        self.confirm = false;
        self.detail.clear();
    }

    fn load_hotspot_empty(&mut self) {
        self.override_snap = true;
        self.hotspot_on = false;
        self.hot_focus = HotFocus::None;
        self.confirm = false;
        wipe(&mut self.hot_ssid);
        wipe(&mut self.hot_psk);
        wipe(&mut self.preedit);
        self.status = HOT_OFF.into();
    }

    fn shown_hot_ssid(&self) -> String {
        if self.hot_focus == HotFocus::Ssid {
            ime::apply_preedit_visible(&self.hot_ssid, &self.preedit, false)
        } else {
            self.hot_ssid.clone()
        }
    }

    /// На кадр попадает только маска. Сырой пароль в строку не кладётся.
    fn shown_hot_psk(&self) -> String {
        if self.hot_focus == HotFocus::Psk {
            shown_secret(&self.hot_psk, &self.preedit)
        } else {
            shown_secret(&self.hot_psk, "")
        }
    }

    fn hotspot_page_sub(&self) -> String {
        if self.hotspot_on {
            "Включена".into()
        } else {
            "Выключена".into()
        }
    }

    fn memory_only(&self) -> bool {
        self.demo || !crate::nav::mutations_allowed()
    }

    fn prepare_view(&mut self, next: View) {
        if self.view == View::Password && next != View::Password {
            self.wipe_wifi_secret();
        }
        if self.view == View::Hotspot && next != View::Hotspot {
            self.wipe_hot_secret();
        }
        if next != View::Hotspot {
            self.hot_focus = HotFocus::None;
        }
        self.confirm = false;
    }

    fn draw_hub(&mut self, c: &mut Canvas, nm: &NmSnapshot, status: &str, mobile_sub: &str) -> f32 {
        let mut y = 0.0;
        y = notes(c, y, &nm.error, status);
        let wifi = Row {
            icon_bg: BLUE2,
            glyph: WIFI,
            title: "Wi‑Fi",
            subtitle: None,
            trailing: None,
            chevron: false,
        };
        y = self.hit_toggle(c, y, &wifi, nm.wifi_enabled, HitKind::Wifi);
        let caption = wifi_row_sub(nm);
        let open = Row {
            icon_bg: BLUE2,
            glyph: WIFI,
            title: "Доступные сети",
            subtitle: Some(&caption),
            trailing: None,
            chevron: true,
        };
        y = self.hit_row(c, y, &open, HitKind::OpenWifi);
        let mobile = Row {
            icon_bg: TEAL,
            glyph: CELL,
            title: "Мобильная сеть",
            subtitle: if mobile_sub.is_empty() {
                None
            } else {
                Some(mobile_sub)
            },
            trailing: None,
            chevron: true,
        };
        y = self.hit_row(c, y, &mobile, HitKind::OpenMobile);
        let hot_sub = if self.hotspot_on {
            "Включена"
        } else {
            "Выключена"
        };
        let hot = Row {
            icon_bg: ORANGE,
            glyph: WIFI,
            title: "Точка доступа",
            subtitle: Some(hot_sub),
            trailing: None,
            chevron: true,
        };
        y = self.hit_row(c, y, &hot, HitKind::OpenHotspot);
        end(y)
    }

    fn draw_wifi(&mut self, c: &mut Canvas, nm: &NmSnapshot, status: &str) -> f32 {
        let mut y = 0.0;
        let caption = wifi_row_sub(nm);
        let wifi = Row {
            icon_bg: BLUE2,
            glyph: WIFI,
            title: "Wi‑Fi",
            subtitle: Some(&caption),
            trailing: None,
            chevron: false,
        };
        y = self.hit_toggle(c, y, &wifi, nm.wifi_enabled, HitKind::Wifi);
        y = self.button(c, y, "Обновить", BtnKind::Secondary, HitKind::Scan);
        y = notes(c, y, &nm.error, status);
        if !nm.wifi_enabled {
            y = note(c, y, "Выключено");
            return end(y);
        }
        y += c.section(y, "Сети");
        if nm.aps.is_empty() {
            y += c.empty(y, NO_NETS);
            return end(y);
        }
        y = self.ap_rows(c, y, &nm.aps);
        end(y)
    }

    fn draw_detail(
        &mut self,
        c: &mut Canvas,
        nm: &NmSnapshot,
        status: &str,
        ssid: &str,
        confirm: bool,
    ) -> f32 {
        let ap = nm.aps.iter().find(|a| a.ssid == ssid);
        let signal = ap
            .map(|a| format!("{}%", a.signal))
            .unwrap_or_else(|| "—".into());
        let sec = security_label(ap);
        let mut y = 0.0;
        y += c.kv(y, "Сигнал", &signal);
        y += c.kv(y, "Защита", &sec);
        y = notes(c, y, &nm.error, status);
        y = self.forget_controls(c, y, ssid, confirm);
        end(y)
    }

    fn draw_password(
        &mut self,
        c: &mut Canvas,
        error: &str,
        status: &str,
        _ssid: &str,
        shown: &str,
    ) -> f32 {
        let mut y = 0.0;
        // Имя сети уже в шапке. Поле всегда в фокусе: тап по нему не подключает.
        y += c.field(y, "Пароль", shown, true, true);
        y = notes(c, y, error, status);
        y = self.button(c, y, "Подключиться", BtnKind::Primary, HitKind::Connect);
        y = self.button(c, y, "Отмена", BtnKind::Secondary, HitKind::Cancel);
        end(y)
    }

    fn draw_hotspot(
        &mut self,
        c: &mut Canvas,
        status: &str,
        ssid: &str,
        psk_shown: &str,
        on: bool,
        focus: HotFocus,
    ) -> f32 {
        let mut y = 0.0;
        let sub = self.hotspot_page_sub();
        let row = Row {
            icon_bg: ORANGE,
            glyph: WIFI,
            title: "Точка доступа",
            subtitle: Some(&sub),
            trailing: None,
            chevron: false,
        };
        y = self.hit_toggle(c, y, &row, on, HitKind::HotspotToggle);
        y = self.hit_field(
            c,
            y,
            "Имя сети",
            ssid,
            focus == HotFocus::Ssid,
            false,
            HitKind::FocusSsid,
        );
        y = self.hit_field(
            c,
            y,
            "Пароль",
            psk_shown,
            focus == HotFocus::Psk,
            true,
            HitKind::FocusPsk,
        );
        y = note(c, y, status);
        let label = if on {
            "Выключить"
        } else {
            "Включить"
        };
        let kind = if on {
            BtnKind::Secondary
        } else {
            BtnKind::Primary
        };
        y = self.button(c, y, label, kind, HitKind::HotspotToggle);
        end(y)
    }

    fn draw_props(
        &mut self,
        c: &mut Canvas,
        nm: &NmSnapshot,
        status: &str,
        ssid: &str,
        confirm: bool,
    ) -> f32 {
        let ap = nm.aps.iter().find(|a| a.ssid == ssid);
        let mut y = 0.0;
        let ssid_v = if ssid.is_empty() { "—" } else { ssid };
        y += c.kv(y, "SSID", ssid_v);
        let bssid = ap
            .map(|a| a.bssid.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("—");
        y += draw_bssid(c, y, bssid);
        let signal = ap
            .map(|a| format!("{}%", a.signal))
            .unwrap_or_else(|| "—".into());
        y += c.kv(y, "Сигнал", &signal);
        let sec = security_label(ap);
        y += c.kv(y, "Защита", &sec);
        if let Some(mhz) = ap.and_then(|a| freq_label(a.frequency)) {
            y += c.kv(y, "Частота", &mhz);
        }
        if ap.is_some_and(|a| a.active) {
            let ip = if nm.ipv4.is_empty() {
                "—"
            } else {
                nm.ipv4.as_str()
            };
            y += c.kv(y, "IPv4", ip);
        }
        y = notes(c, y, &nm.error, status);
        if ap.is_some_and(|a| a.saved) {
            y = self.forget_controls(c, y, ssid, confirm);
        }
        end(y)
    }

    fn ap_rows(&mut self, c: &mut Canvas, mut y: f32, aps: &[Ap]) -> f32 {
        for ap in aps {
            let h = widgets::ROW_SUB;
            let vy = y - c.scroll + widgets::HEADER_H;
            if vy + h > widgets::HEADER_H && vy < c.vh {
                paint_ap_row(c, y, vy, h, ap);
            }
            let split = (c.vw - INFO_W).max(0.0);
            self.hits.push(Hit {
                y0: y,
                y1: y + h,
                x0: split,
                x1: f32::MAX,
                kind: HitKind::Props(ap.ssid.clone()),
            });
            self.hits.push(Hit {
                y0: y,
                y1: y + h,
                x0: 0.0,
                x1: split,
                kind: HitKind::Ap(ap.ssid.clone()),
            });
            y += h;
        }
        y
    }

    fn forget_controls(&mut self, c: &mut Canvas, mut y: f32, ssid: &str, confirm: bool) -> f32 {
        if confirm {
            let q = format!("Забыть сеть «{ssid}»?");
            y += c.paragraph(y, &q);
            y = self.button(c, y, "Да", BtnKind::Danger, HitKind::DoForget);
            y = self.button(c, y, "Отмена", BtnKind::Secondary, HitKind::Cancel);
        } else {
            y = self.button(c, y, "Забыть", BtnKind::Danger, HitKind::AskForget);
        }
        y
    }

    fn hit_toggle(
        &mut self,
        c: &mut Canvas,
        y: f32,
        row: &Row<'_>,
        on: bool,
        kind: HitKind,
    ) -> f32 {
        let h = c.toggle(y, row, on);
        self.push(y, h, kind);
        y + h
    }

    fn hit_row(&mut self, c: &mut Canvas, y: f32, row: &Row<'_>, kind: HitKind) -> f32 {
        let h = c.row(y, row);
        self.push(y, h, kind);
        y + h
    }

    fn hit_field(
        &mut self,
        c: &mut Canvas,
        y: f32,
        label: &str,
        value: &str,
        focused: bool,
        secret: bool,
        kind: HitKind,
    ) -> f32 {
        let h = c.field(y, label, value, focused, secret);
        self.push(y, h, kind);
        y + h
    }

    fn button(&mut self, c: &mut Canvas, y: f32, label: &str, kind: BtnKind, hit: HitKind) -> f32 {
        let h = c.button(y, label, kind);
        self.push(y, h, hit);
        y + h
    }

    fn push(&mut self, y0: f32, h: f32, kind: HitKind) {
        self.hits.push(Hit {
            y0,
            y1: y0 + h,
            x0: 0.0,
            x1: f32::MAX,
            kind,
        });
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<HitKind> {
        self.hits
            .iter()
            .find(|h| y >= h.y0 && y < h.y1 && x >= h.x0 && x < h.x1)
            .map(|h| h.kind.clone())
    }

    fn toggle_wifi(&mut self) -> Effect {
        let on = !self.nm_snap.wifi_enabled;
        if self.memory_only() {
            self.nm_snap.wifi_enabled = on;
            return Effect::Dirty;
        }
        match self.nm.set_wifi(on) {
            Ok(()) => {
                self.nm_snap = self.nm.snapshot();
                self.nm_snap.wifi_enabled = on;
                if self.nm_snap.error.is_empty() {
                    self.status.clear();
                }
            }
            Err(e) => self.status = e,
        }
        Effect::Dirty
    }

    fn open_ap(&mut self, ssid: String) -> Effect {
        let Some(ap) = self.nm_snap.aps.iter().find(|a| a.ssid == ssid).cloned() else {
            return Effect::None;
        };
        if ap.security.is_empty() || ap.saved {
            return self.start_connect(ssid, None);
        }
        self.detail = ssid;
        self.confirm = false;
        self.wipe_wifi_secret();
        self.status.clear();
        self.view = View::Password;
        Effect::Dirty
    }

    fn open_props(&mut self, ssid: String) -> Effect {
        self.detail = ssid;
        self.confirm = false;
        self.status.clear();
        self.view = View::Props;
        Effect::Dirty
    }

    fn start_scan(&mut self) -> Effect {
        if self.job_busy() {
            self.status = BUSY.into();
            return Effect::Dirty;
        }
        if self.memory_only() {
            self.status = DEMO_SCAN.into();
            return Effect::Dirty;
        }
        self.status = BUSY.into();
        self.spawn(JobKind::Scan, String::new(), None);
        Effect::Dirty
    }

    fn start_connect(&mut self, ssid: String, password: Option<String>) -> Effect {
        if self.memory_only() {
            if let Some(mut pw) = password {
                wipe(&mut pw);
            }
            self.wipe_wifi_secret();
            self.status = DEMO_CONNECT.into();
            return Effect::Dirty;
        }
        if self.job_busy() {
            if let Some(mut pw) = password {
                wipe(&mut pw);
            }
            self.status = BUSY.into();
            return Effect::Dirty;
        }
        self.status = BUSY.into();
        self.spawn(JobKind::Connect, ssid, password);
        Effect::Dirty
    }

    fn start_forget(&mut self) -> Effect {
        let ssid = self.detail.clone();
        if ssid.is_empty() {
            return Effect::None;
        }
        if self.memory_only() {
            let mut drop_ip = false;
            for ap in &mut self.nm_snap.aps {
                if ap.ssid == ssid {
                    if ap.active {
                        drop_ip = true;
                    }
                    ap.saved = false;
                    ap.active = false;
                }
            }
            if drop_ip {
                self.nm_snap.ipv4.clear();
            }
            sort_aps(&mut self.nm_snap.aps);
            self.confirm = false;
            self.status.clear();
            self.view = View::Wifi;
            return Effect::Dirty;
        }
        if self.job_busy() {
            self.status = BUSY.into();
            return Effect::Dirty;
        }
        self.status = BUSY.into();
        self.spawn(JobKind::Forget, ssid, None);
        Effect::Dirty
    }

    fn submit_password(&mut self) -> Effect {
        self.commit_preedit_to_focus();
        if self.password.is_empty() {
            self.status = "Введите пароль".into();
            return Effect::Dirty;
        }
        let ssid = self.detail.clone();
        let pw = std::mem::take(&mut self.password);
        self.start_connect(ssid, Some(pw))
    }

    fn toggle_hotspot(&mut self) -> Effect {
        self.commit_preedit_to_focus();
        let was = self.hot_focus;
        self.hot_focus = HotFocus::None;
        let effect = if self.hotspot_on {
            self.request_hotspot_off()
        } else {
            self.request_hotspot_on()
        };
        if self.status == PSK_SHORT || self.status == SSID_EMPTY {
            self.hot_focus = if was == HotFocus::None {
                HotFocus::Psk
            } else {
                was
            };
        }
        effect
    }

    fn request_hotspot_on(&mut self) -> Effect {
        let ssid = self.hot_ssid.trim().to_string();
        if let Some(msg) = reject_hotspot(&ssid, &self.hot_psk) {
            self.status = msg.to_string();
            return Effect::Dirty;
        }
        if self.memory_only() {
            self.hotspot_on = true;
            self.status.clear();
            return Effect::Dirty;
        }
        if self.job_busy() {
            self.status = BUSY.into();
            return Effect::Dirty;
        }
        self.status = BUSY.into();
        let psk = self.hot_psk.clone();
        self.spawn(JobKind::HotspotStart, ssid, Some(psk));
        Effect::Dirty
    }

    fn request_hotspot_off(&mut self) -> Effect {
        if self.memory_only() {
            self.hotspot_on = false;
            self.status.clear();
            return Effect::Dirty;
        }
        if self.job_busy() {
            self.status = BUSY.into();
            return Effect::Dirty;
        }
        self.status = BUSY.into();
        let ssid = self.hot_ssid.clone();
        self.spawn(JobKind::HotspotStop, ssid, None);
        Effect::Dirty
    }

    fn set_hot_focus(&mut self, next: HotFocus) {
        if self.hot_focus != next {
            self.commit_preedit_to_focus();
            self.hot_focus = next;
        }
    }

    fn commit_preedit_to_focus(&mut self) {
        if self.preedit.is_empty() {
            return;
        }
        let mut pre = std::mem::take(&mut self.preedit);
        match self.view {
            View::Password => ime::apply_commit(&mut self.password, &pre),
            View::Hotspot => match self.hot_focus {
                HotFocus::Ssid => ime::apply_commit(&mut self.hot_ssid, &pre),
                HotFocus::Psk => ime::apply_commit(&mut self.hot_psk, &pre),
                HotFocus::None => {}
            },
            _ => {}
        }
        wipe(&mut pre);
    }

    fn spawn(&mut self, kind: JobKind, ssid: String, password: Option<String>) {
        {
            let mut slot = self.job.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(Job {
                kind,
                ssid: ssid.clone(),
                result: None,
            });
        }
        let slot = Arc::clone(&self.job);
        std::thread::spawn(move || {
            let client = NmClient::connect();
            let result = match kind {
                JobKind::Scan => client.request_scan(),
                JobKind::Connect => client.connect_wifi(&ssid, password.as_deref()),
                JobKind::Forget => client.forget(&ssid),
                JobKind::HotspotStart => {
                    let psk = password.as_deref().unwrap_or("");
                    client.start_hotspot(&ssid, psk)
                }
                JobKind::HotspotStop => client.stop_hotspot(),
            };
            if let Some(mut pw) = password {
                wipe(&mut pw);
            }
            let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = g.as_mut() {
                if job.kind == kind && job.ssid == ssid && job.result.is_none() {
                    job.result = Some(result);
                }
            }
        });
    }

    fn job_busy(&self) -> bool {
        self.job
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|j| j.result.is_none())
    }

    fn take_job(&mut self) -> Option<(JobKind, Result<(), String>)> {
        let mut g = self.job.lock().unwrap_or_else(|e| e.into_inner());
        let ready = g.as_ref().is_some_and(|j| j.result.is_some());
        if !ready {
            return None;
        }
        let job = g.take()?;
        Some((
            job.kind,
            job.result.unwrap_or_else(|| Err("ошибка сети".into())),
        ))
    }

    fn apply_job(&mut self, kind: JobKind, res: Result<(), String>) -> Option<bool> {
        match (kind, res) {
            (JobKind::Connect, Ok(())) => {
                self.wipe_wifi_secret();
                self.status.clear();
                self.confirm = false;
                self.view = View::Wifi;
                None
            }
            (JobKind::Forget, Ok(())) => {
                self.status.clear();
                self.confirm = false;
                self.view = View::Wifi;
                None
            }
            (JobKind::Scan, Ok(())) => {
                self.clear_busy();
                None
            }
            (JobKind::HotspotStart, Ok(())) => {
                self.clear_busy();
                Some(true)
            }
            (JobKind::HotspotStop, Ok(())) => {
                self.clear_busy();
                Some(false)
            }
            (_, Err(e)) => {
                self.status = e;
                self.confirm = false;
                None
            }
        }
    }

    fn clear_busy(&mut self) {
        if self.status == BUSY {
            self.status.clear();
        }
    }

    fn wipe_wifi_secret(&mut self) {
        wipe(&mut self.password);
        wipe(&mut self.preedit);
    }

    fn wipe_hot_secret(&mut self) {
        wipe(&mut self.hot_psk);
        wipe(&mut self.preedit);
        self.hot_focus = HotFocus::None;
        if self.demo {
            self.hot_psk = DEMO_PSK.to_string();
        }
    }
}

impl Drop for NetworkPage {
    fn drop(&mut self) {
        wipe(&mut self.password);
        wipe(&mut self.preedit);
        wipe(&mut self.hot_psk);
    }
}

fn view_from(view: &str) -> Option<View> {
    Some(match view {
        "hub" => View::Hub,
        "wifi" | "wifi-long" | "wifi-empty" => View::Wifi,
        "wifi-saved" => View::Detail,
        "password" => View::Password,
        "hotspot" | "hotspot-empty" => View::Hotspot,
        "props" => View::Props,
        _ => return None,
    })
}

fn classic_show(view: &str) -> bool {
    matches!(
        view,
        "hub" | "wifi" | "wifi-saved" | "password" | "hotspot" | "props"
    )
}

fn shown_secret(committed: &str, preedit: &str) -> String {
    ime::apply_preedit_visible(committed, preedit, true)
}

/// Хром (карточка, текст). Кружок значка сюда не проводить.
fn chrome(rgb: [u8; 3]) -> Color {
    let rgb = theme::live(rgb);
    Color::rgba(rgb[0], rgb[1], rgb[2], 255)
}

fn flat(rgb: [u8; 3]) -> Color {
    Color::rgba(rgb[0], rgb[1], rgb[2], 255)
}

/// Правый край подписи ряда. Шеврон до vw-48 и зазор 8 dp — левее vw-12.
fn row_text_right(vw: f32) -> f32 {
    (vw - 48.0 - 8.0).max(ROW_TEXT_X)
}

fn paint_ap_row(c: &mut Canvas, y: f32, vy: f32, h: f32, ap: &Ap) {
    let pad = widgets::PAD;
    let inset_y = 4.0;
    let w = (c.vw - 2.0 * pad).max(0.0);
    let ch = (h - 2.0 * inset_y).max(0.0);
    let pressed = c.pressed_y.is_some_and(|py| py >= y && py < y + h);
    let bg = if pressed {
        theme::HIGHLIGHT
    } else {
        theme::CARD
    };
    if w > 0.5 && ch > 0.5 {
        let rad = 10.0_f32.min(w.min(ch) / 2.0);
        c.cv
            .rrect(Rect::new(pad, vy + inset_y, w, ch), rad, chrome(bg));
    }
    let cx = pad + 28.0;
    let cy = vy + h * 0.5;
    let r = 20.0_f32.max(0.5 / c.cv.scale.max(0.1));
    // Кружок значка — не live().
    c.cv.circle(cx, cy, r, flat(BLUE2));
    c.cv.icon(ap_glyph(ap), cx, cy, 22.0, flat(theme::WHITE));
    c.cv
        .icon(theme::CHEVRON, c.vw - 28.0, cy, 24.0, chrome(theme::TEXT_DIM));

    let max_dp = (row_text_right(c.vw) - ROW_TEXT_X).max(0.0);
    let title_st = TextStyle::medium(theme::dp_text(16.0), chrome(theme::TEXT));
    let sub_st = TextStyle::regular(theme::dp_text(13.0), chrome(theme::TEXT_DIM));
    let title = c.cv.ellipsize(&ap.ssid, &title_st, max_dp);
    let th = title_st.line_h();
    let sh = sub_st.line_h();
    let gap = 2.0;
    let top = vy + (h - (th + gap + sh)) * 0.5;
    c.cv.text(ROW_TEXT_X, top, &title, &title_st);
    draw_signal_line(c, ROW_TEXT_X, top + th + gap, ap, &sub_st, max_dp);
}

/// Процент сигнала рисуется целиком. Хвост (« · Подключено») обрезается, если не влезает.
fn draw_signal_line(c: &mut Canvas, x: f32, y: f32, ap: &Ap, st: &TextStyle, max_dp: f32) {
    let full = ap_subtitle(ap);
    let pct = format!("{}%", ap.signal);
    if c.cv.measure(&full, st) <= max_dp {
        c.cv.text(x, y, &full, st);
        return;
    }
    c.cv.text(x, y, &pct, st);
    if !full.starts_with(&pct) {
        return;
    }
    let pw = c.cv.measure(&pct, st);
    let room = max_dp - pw;
    if room <= 1.0 {
        return;
    }
    let tail = c.cv.ellipsize(&full[pct.len()..], st, room);
    if !tail.is_empty() {
        c.cv.text(x + pw, y, &tail, st);
    }
}

/// Короткий BSSID — обычная строка kv. Длинный hex переносится и не заходит за vw-12.
fn draw_bssid(c: &mut Canvas, y: f32, bssid: &str) -> f32 {
    let pad = widgets::PAD;
    let right = c.vw - 12.0;
    let avail = (right - pad).max(0.0);
    let key_st = TextStyle::regular(theme::dp_text(14.0), chrome(theme::TEXT_DIM));
    let val_st = TextStyle::regular(theme::dp_text(14.0), chrome(theme::TEXT));
    let key_w = c.cv.measure("BSSID", &key_st);
    let val_w = c.cv.measure(bssid, &val_st);
    if key_w + 12.0 + val_w <= avail + 0.5 {
        return c.kv(y, "BSSID", bssid);
    }
    let lines = c.cv.wrap(bssid, &val_st, avail.max(1.0), 4);
    let row = 22.0;
    let n = lines.len().max(1) as f32;
    let h = row + n * row;
    let vy = y - c.scroll + widgets::HEADER_H;
    if vy + h > widgets::HEADER_H && vy < c.vh {
        let key_top = vy + (row - key_st.line_h()) * 0.5;
        c.cv.text(pad, key_top, "BSSID", &key_st);
        if lines.is_empty() {
            let top = vy + row + (row - val_st.line_h()) * 0.5;
            c.cv.text(pad, top, "—", &val_st);
        }
        for (i, line) in lines.iter().enumerate() {
            let top = vy + row * (i as f32 + 1.0) + (row - val_st.line_h()) * 0.5;
            c.cv.text(pad, top, line, &val_st);
        }
    }
    h
}

fn long_demo_aps() -> Vec<Ap> {
    vec![
        ap("Дом", 84, "WPA2", true, true, "AA:BB:CC:DD:EE:11", 2412),
        ap("Офис", 61, "WPA2", false, true, "AA:BB:CC:DD:EE:12", 5180),
        ap(LONG_RU_SSID, 44, "WPA2", false, false, LONG_HEX_BSSID, 5220),
        ap("Гостевая", 23, "", false, false, "AA:BB:CC:DD:EE:14", 2437),
    ]
}

fn notes(c: &mut Canvas, y: f32, error: &str, status: &str) -> f32 {
    let y = note(c, y, error);
    if status.is_empty() || status == error {
        y
    } else {
        note(c, y, status)
    }
}

fn note(c: &mut Canvas, y: f32, text: &str) -> f32 {
    if text.is_empty() {
        y
    } else {
        y + c.paragraph(y, text)
    }
}

fn end(y: f32) -> f32 {
    y + 24.0
}

fn hub_summary(nm: &NmSnapshot) -> String {
    if !nm.wifi_enabled {
        "Wi‑Fi выключен".into()
    } else if let Some(ap) = nm.aps.iter().find(|a| a.active) {
        ap.ssid.clone()
    } else {
        "Wi‑Fi включён".into()
    }
}

fn wifi_row_sub(nm: &NmSnapshot) -> String {
    if !nm.wifi_enabled {
        "Выключен".into()
    } else if let Some(ap) = nm.aps.iter().find(|a| a.active) {
        ap.ssid.clone()
    } else {
        "Включён".into()
    }
}

fn ap_subtitle(ap: &Ap) -> String {
    let mut parts = vec![format!("{}%", ap.signal)];
    if ap.active {
        parts.push("Подключено".into());
    } else if ap.saved {
        parts.push("Сохранено".into());
    }
    parts.join(" · ")
}

fn ap_glyph(ap: &Ap) -> char {
    if ap.security.is_empty() {
        SIGNAL
    } else {
        WIFI_LOCK
    }
}

fn security_label(ap: Option<&Ap>) -> String {
    match ap {
        Some(a) if a.security.is_empty() => "Открытая".into(),
        Some(a) => a.security.clone(),
        None => "—".into(),
    }
}

fn freq_label(mhz: u32) -> Option<String> {
    if mhz == 0 {
        None
    } else {
        Some(format!("{mhz} МГц"))
    }
}

/// `Some` — NM не вызывать. Пароль короче 8 символов до шины не доходит.
fn reject_hotspot(ssid: &str, psk: &str) -> Option<&'static str> {
    if ssid.trim().is_empty() {
        Some(SSID_EMPTY)
    } else if psk.chars().count() < 8 {
        Some(PSK_SHORT)
    } else {
        None
    }
}

#[cfg(test)]
fn dispatch_hotspot(ssid: &str, psk: &str, mut call_nm: impl FnMut()) -> Result<(), &'static str> {
    if let Some(msg) = reject_hotspot(ssid, psk) {
        return Err(msg);
    }
    call_nm();
    Ok(())
}

fn wipe(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    for b in &mut bytes {
        *b = 0;
    }
}

fn demo_nm() -> NmSnapshot {
    let mut aps = demo_aps();
    sort_aps(&mut aps);
    NmSnapshot {
        wifi_enabled: true,
        wwan_enabled: true,
        aps,
        ipv4: "192.168.8.20".into(),
        hotspot: false,
        error: String::new(),
    }
}

fn demo_aps() -> Vec<Ap> {
    vec![
        ap("n9-home", 86, "WPA2", true, true, "AA:BB:CC:DD:EE:01", 5180),
        ap("Guest", 62, "", false, false, "AA:BB:CC:DD:EE:02", 2412),
        ap("Cafe", 55, "WPA2", false, true, "AA:BB:CC:DD:EE:03", 2437),
        ap(
            "AndroidAP",
            20,
            "WPA2",
            false,
            false,
            "AA:BB:CC:DD:EE:04",
            2462,
        ),
        ap(
            "Очень длинное имя сети которое не помещается в одну строку списка Wi‑Fi",
            12,
            "WPA3",
            false,
            false,
            "AA:BB:CC:DD:EE:05",
            0,
        ),
        ap(
            "Office",
            70,
            "WPA2",
            false,
            false,
            "AA:BB:CC:DD:EE:06",
            5220,
        ),
        ap("lab-2g", 33, "WPA", false, false, "AA:BB:CC:DD:EE:07", 2412),
        ap(
            "lab-5g",
            48,
            "WPA2/WPA3",
            false,
            false,
            "AA:BB:CC:DD:EE:08",
            5745,
        ),
        ap("printer", 15, "", false, false, "AA:BB:CC:DD:EE:09", 2412),
        ap(
            "n9-guest",
            28,
            "WPA2",
            false,
            true,
            "AA:BB:CC:DD:EE:0A",
            2462,
        ),
        ap("metro-wifi", 8, "", false, false, "AA:BB:CC:DD:EE:0B", 2437),
        ap("hotel", 44, "WPA2", false, false, "AA:BB:CC:DD:EE:0C", 5180),
    ]
}

fn ap(
    ssid: &str,
    signal: u8,
    security: &str,
    active: bool,
    saved: bool,
    bssid: &str,
    frequency: u32,
) -> Ap {
    Ap {
        ssid: ssid.into(),
        signal,
        security: security.into(),
        active,
        saved,
        bssid: bssid.into(),
        frequency,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(kind: HitKind) -> Hit {
        Hit {
            y0: 0.0,
            y1: 40.0,
            x0: 0.0,
            x1: f32::MAX,
            kind,
        }
    }

    #[test]
    fn summaries_stay_short() {
        let page = NetworkPage::demo();
        assert_eq!(page.summary(), "n9-home");
        assert_eq!(hub_summary(&page.nm_snap), "n9-home");
        assert_eq!(wifi_row_sub(&page.nm_snap), "n9-home");
        let mut off = page.nm_snap.clone();
        off.wifi_enabled = false;
        assert_eq!(hub_summary(&off), "Wi‑Fi выключен");
        assert_eq!(wifi_row_sub(&off), "Выключен");
        off.wifi_enabled = true;
        for ap in &mut off.aps {
            ap.active = false;
        }
        assert_eq!(hub_summary(&off), "Wi‑Fi включён");
        assert_eq!(wifi_row_sub(&off), "Включён");
    }

    #[test]
    fn demo_covers_strength_open_saved_and_long_name() {
        let page = NetworkPage::demo();
        let aps = &page.nm_snap.aps;
        assert_eq!(aps[0].ssid, "n9-home");
        assert!(aps[0].active && aps[0].saved);
        assert_eq!(aps[0].signal, 86);
        assert_eq!(aps[0].frequency, 5180);
        assert!(aps.iter().any(|a| a.security.is_empty()));
        assert!(aps.iter().any(|a| a.ssid.chars().count() > 32));
        assert!(
            aps.iter()
                .map(|a| a.signal)
                .collect::<std::collections::HashSet<_>>()
                .len()
                >= 4
        );
        assert_eq!(page.nm_snap.ipv4, "192.168.8.20");
        assert!(!page.hotspot_on);
        assert_eq!(page.hot_ssid, "n9-hotspot");
        assert!(page.hot_psk.chars().count() >= 8);
        assert!(!page.keyboard_secret());
        assert!(!page.wants_keyboard());
    }

    #[test]
    fn subtitle_strength_saved_connected_and_lock() {
        let mut row = ap("n9-home", 86, "WPA2", true, true, "aa", 5180);
        assert_eq!(ap_subtitle(&row), "86% · Подключено");
        assert_eq!(ap_glyph(&row), WIFI_LOCK);
        row.active = false;
        assert_eq!(ap_subtitle(&row), "86% · Сохранено");
        row.saved = false;
        assert_eq!(ap_subtitle(&row), "86%");
        row.security.clear();
        assert_eq!(ap_glyph(&row), SIGNAL);
        assert_eq!(freq_label(5180).as_deref(), Some("5180 МГц"));
        assert_eq!(freq_label(0), None);
    }

    #[test]
    fn show_views_password_secret_and_back_wipes() {
        let mut page = NetworkPage::demo();
        assert!(matches!(page.view, View::Hub));
        page.show("nope");
        assert!(matches!(page.view, View::Hub));
        page.show("wifi");
        assert!(page.on_back());
        assert!(matches!(page.view, View::Hub));
        assert!(!page.on_back());

        page.show("password");
        assert_eq!(page.title(), "n9-home");
        assert!(page.wants_keyboard());
        assert!(page.keyboard_secret());
        page.commit_text("secret-pass");
        assert_eq!(page.password, "secret-pass");
        page.show("hotspot");
        assert_eq!(page.password, "");
        assert!(matches!(page.view, View::Hotspot));
        assert!(!page.keyboard_secret());
        assert!(!page.wants_keyboard());
        page.hot_focus = HotFocus::Ssid;
        assert!(page.wants_keyboard());
        assert!(!page.keyboard_secret());
        page.hot_focus = HotFocus::Psk;
        assert!(page.keyboard_secret());

        page.show("props");
        assert!(matches!(page.view, View::Props));
        assert_eq!(page.detail, "n9-home");
        page.show("wifi-saved");
        assert!(matches!(page.view, View::Detail));
        assert_eq!(page.detail, "n9-home");
    }

    #[test]
    fn tap_open_or_saved_connects_locked_asks_chevron_opens_props() {
        let mut page = NetworkPage::demo();
        page.show("wifi");
        page.hits = vec![wide(HitKind::Ap("Guest".into()))];
        page.on_tap(8.0, 8.0);
        assert_eq!(page.status, DEMO_CONNECT);
        assert!(matches!(page.view, View::Wifi));
        assert!(!page.status.contains("n9osdemo"));

        page.hits = vec![wide(HitKind::Ap("Cafe".into()))];
        page.on_tap(8.0, 8.0);
        assert!(matches!(page.view, View::Wifi));

        page.hits = vec![wide(HitKind::Ap("AndroidAP".into()))];
        page.on_tap(8.0, 8.0);
        assert!(matches!(page.view, View::Password));
        assert_eq!(page.detail, "AndroidAP");
        assert!(page.password.is_empty());
        assert!(page.keyboard_secret());

        page.show("wifi");
        page.hits = vec![
            Hit {
                y0: 0.0,
                y1: 40.0,
                x0: 300.0,
                x1: f32::MAX,
                kind: HitKind::Props("Cafe".into()),
            },
            Hit {
                y0: 0.0,
                y1: 40.0,
                x0: 0.0,
                x1: 300.0,
                kind: HitKind::Ap("Cafe".into()),
            },
        ];
        page.on_tap(320.0, 10.0);
        assert!(matches!(page.view, View::Props));
        assert_eq!(page.detail, "Cafe");
    }

    #[test]
    fn hits_use_content_y_not_screen() {
        let mut page = NetworkPage::demo();
        page.show("wifi");
        page.hits = vec![Hit {
            y0: 5000.0,
            y1: 5072.0,
            x0: 0.0,
            x1: 300.0,
            kind: HitKind::Ap("metro-wifi".into()),
        }];
        page.on_tap(10.0, 100.0);
        assert!(page.status.is_empty());
        page.on_tap(10.0, 5030.0);
        assert_eq!(page.status, DEMO_CONNECT);
        assert!(matches!(page.view, View::Wifi));
    }

    #[test]
    fn forget_demo_drops_one_saved_network() {
        let mut page = NetworkPage::demo();
        page.show("wifi-saved");
        page.confirm = true;
        assert_eq!(page.start_forget(), Effect::Dirty);
        assert!(matches!(page.view, View::Wifi));
        let home = page
            .nm_snap
            .aps
            .iter()
            .find(|a| a.ssid == "n9-home")
            .unwrap();
        assert!(!home.saved && !home.active);
        let cafe = page.nm_snap.aps.iter().find(|a| a.ssid == "Cafe").unwrap();
        assert!(cafe.saved);
        assert!(page.nm_snap.ipv4.is_empty());
    }

    #[test]
    fn password_submit_demo_hides_secret() {
        let mut page = NetworkPage::demo();
        page.show("password");
        page.password = "secret-pass".into();
        page.preedit = "xx".into();
        page.hits = vec![wide(HitKind::Connect)];
        page.on_tap(4.0, 4.0);
        assert!(!page.status.contains("secret"));
        assert!(!page.status.contains("xx"));
        assert!(page.password.is_empty());
        assert_eq!(page.status, DEMO_CONNECT);
    }

    #[test]
    fn short_hotspot_password_does_not_call_nm() {
        let mut calls = 0u32;
        assert_eq!(
            dispatch_hotspot("n9-hotspot", "1234567", || calls += 1),
            Err("Пароль короче 8 символов")
        );
        assert_eq!(calls, 0);
        assert_eq!(
            dispatch_hotspot("n9-hotspot", "пароль1", || calls += 1),
            Err("Пароль короче 8 символов")
        );
        assert_eq!(calls, 0);
        assert_eq!(
            dispatch_hotspot("  ", "12345678", || calls += 1),
            Err("Введите имя сети")
        );
        assert_eq!(calls, 0);
        assert_eq!(
            dispatch_hotspot("n9-hotspot", "12345678", || calls += 1),
            Ok(())
        );
        assert_eq!(calls, 1);
        assert!(reject_hotspot("n9", "пароль12").is_none());

        let mut page = NetworkPage::demo();
        page.show("hotspot");
        page.hot_psk = "1234567".into();
        assert_eq!(page.toggle_hotspot(), Effect::Dirty);
        assert_eq!(page.status, "Пароль короче 8 символов");
        assert!(!page.hotspot_on);
        assert!(!page.job_busy());
        assert!(!page.status.contains("1234567"));
    }

    #[test]
    fn hotspot_back_wipes_live_psk_and_restores_demo_filler() {
        let mut page = NetworkPage::demo();
        page.show("hotspot");
        page.hot_psk = "12345678".into();
        page.demo = false;
        assert!(page.on_back());
        assert!(matches!(page.view, View::Hub));
        assert!(page.hot_psk.is_empty());

        let mut page = NetworkPage::demo();
        page.show("hotspot");
        page.hot_psk = "12345678".into();
        assert!(page.on_back());
        assert_eq!(page.hot_psk, DEMO_PSK);
        assert!(!page.keyboard_secret());
    }

    #[test]
    fn mobile_show_keeps_wifi_summary() {
        let mut page = NetworkPage::demo();
        for v in ["mobile", "apn", "apn-edit"] {
            page.show(v);
            assert!(matches!(page.view, View::Mobile));
            let _ = page.title();
            let _ = page.wants_keyboard();
            let _ = page.keyboard_secret();
            assert_eq!(page.summary(), "n9-home");
        }
    }

    fn wifi_frame_line(page: &NetworkPage) -> String {
        let mut parts = vec![wifi_row_sub(&page.nm_snap), "Обновить".into()];
        if !page.nm_snap.error.is_empty() {
            parts.push(page.nm_snap.error.clone());
        }
        if !page.status.is_empty() && page.status != page.nm_snap.error {
            parts.push(page.status.clone());
        }
        if !page.nm_snap.wifi_enabled {
            parts.push("Выключено".into());
        } else {
            parts.push("Сети".into());
            if page.nm_snap.aps.is_empty() {
                parts.push(NO_NETS.into());
            } else {
                for ap in &page.nm_snap.aps {
                    parts.push(ap.ssid.clone());
                    parts.push(ap_subtitle(ap));
                }
            }
        }
        parts.join("\n")
    }

    fn hotspot_frame_line(page: &NetworkPage) -> String {
        format!(
            "{}\n{}\n{}\n{}\n{}",
            page.hotspot_page_sub(),
            page.shown_hot_ssid(),
            page.shown_hot_psk(),
            page.status,
            if page.hotspot_on {
                "Выключить"
            } else {
                "Включить"
            }
        )
    }

    #[test]
    fn row_label_stops_before_vw_minus_12() {
        let vw = 1080.0 / 2.75;
        assert!(row_text_right(vw) <= vw - 12.0);
        assert!(row_text_right(vw) > 72.0);
    }

    #[test]
    fn wifi_empty_has_no_demo_list_and_long_keeps_ssid() {
        let mut page = NetworkPage::demo();
        assert!(page.nm_snap.aps.iter().any(|a| a.ssid == "n9-home"));
        page.show("wifi-empty");
        assert!(matches!(page.view, View::Wifi));
        assert!(page.nm_snap.wifi_enabled);
        assert!(page.nm_snap.aps.is_empty());
        let line = wifi_frame_line(&page);
        assert!(!line.contains("n9-home"));
        assert!(line.contains("Сетей нет"));
        assert!(line.contains("Обновить"));
        assert!(!line.contains("недоступно"));
        assert!(!line.contains("отключено"));
        assert!(!line.contains("Выключено"));

        page.show("wifi-long");
        assert!((3..=4).contains(&page.nm_snap.aps.len()));
        let long = page
            .nm_snap
            .aps
            .iter()
            .find(|a| a.ssid.chars().count() > 70)
            .expect("long ssid");
        assert!(long.ssid.chars().any(|ch| ('А'..='я').contains(&ch)));
        assert!(!long.ssid.contains('…'));
        assert!(long.bssid.chars().count() > 32);
        assert!(long
            .bssid
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() || ch == ':'));
        assert_eq!(page.nm_snap.aps.len(), 4);
        assert!(page.nm_snap.wifi_enabled);

        page.show("wifi");
        assert!(page.nm_snap.aps.iter().any(|a| a.ssid == "n9-home"));
        assert!(!page.override_snap);
    }

    #[test]
    fn hotspot_frame_masks_psk_and_empty_is_calm() {
        let mut page = NetworkPage::demo();
        page.show("hotspot");
        let raw = page.hot_psk.clone();
        assert!(raw.chars().count() >= 8);
        let line = hotspot_frame_line(&page);
        assert!(!line.contains(&raw));
        assert!(line.chars().filter(|c| *c == '•').count() >= 8);
        assert!(line.contains("n9-hotspot"));
        assert!(!line.contains("недоступно"));

        page.password = "secret-pass".into();
        page.show("password");
        page.password = "secret-pass".into();
        page.preedit = "yy".into();
        let pw = shown_secret(&page.password, &page.preedit);
        assert!(!pw.contains("secret"));
        assert!(!pw.contains("yy"));
        assert!(pw.chars().all(|c| c == '•'));

        page.show("hotspot-empty");
        assert!(matches!(page.view, View::Hotspot));
        assert!(!page.hotspot_on);
        assert!(page.hot_ssid.is_empty());
        assert!(page.hot_psk.is_empty());
        let line = hotspot_frame_line(&page);
        assert!(line.contains("Точка доступа выключена"));
        assert!(!line.contains("недоступно"));
        assert!(!line.contains(&raw));
        assert!(!line.contains('•'));
        assert!(!page.job_busy());
    }

    #[test]
    fn forget_still_asks_before_it_drops() {
        let mut page = NetworkPage::demo();
        page.show("wifi-saved");
        page.hits = vec![wide(HitKind::AskForget)];
        page.on_tap(4.0, 4.0);
        assert!(page.confirm);
        assert!(page
            .nm_snap
            .aps
            .iter()
            .any(|a| a.ssid == "n9-home" && a.saved));
        page.hits = vec![wide(HitKind::DoForget)];
        page.on_tap(4.0, 4.0);
        assert!(page
            .nm_snap
            .aps
            .iter()
            .any(|a| a.ssid == "n9-home" && !a.saved));
    }
}
