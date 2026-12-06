// КОНТРАКТ: Kind, State, Row, is_open, max_scroll, on_tile, on_act, draw, poll, demo.
// Короткий тап Wi-Fi или Bluetooth открывает список в шторке. Длинное нажатие плитки — по-прежнему n9-settings.
// Шапка: заголовок, «Назад» (MenuBack) и переключатель (MenuToggle → toggle_wifi / toggle_bt). Хиты ≥ 48 dp.
// Строка подключает или отключает через spawn. Выключенное радио само не включается.
// Пустой успешный поиск — «Нет сетей» / «Нет устройств». Сбой команды — err. Радио выкл — «Выключено», без списка.
// poll при закрытом меню и при N9_DUMP внешние команды не вызывает.
// nmcli и bluetoothctl идут в потоке «n9-qsmenu» под `timeout` (аудит 07.12, п. 11): раньше они
// шли синхронно в UI-потоке каждые 3 с, и зависший bluetoothd вешал оболочку целиком.
// Главный поток ждёт список не дольше LOAD_WAIT; не успел — поток по готовности будит цикл (`take_loaded`).
use super::mpris::Worker;
use super::shade;
use super::{qs_dev, qs_net, Act, Hit, Shell, Tile};
use crate::draw::*;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) enum Kind {
    #[default]
    None,
    Wifi,
    Bt,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    pub key: String,
    pub title: String,
    pub sub: String,
    pub on: bool,
}

#[derive(Default)]
pub(super) struct State {
    pub kind: Kind,
    pub scroll: f32,
    pub rows: Vec<Row>,
    pub err: String,
    pub loading: bool,
}

const ROW_H: f32 = 52.0;
const HEADER_H: f32 = 56.0;
const BACK_W: f32 = 96.0;
const TOG_W: f32 = 64.0;
const PAD_X: f32 = 12.0;
/// Потолок одной команды (секунды, для `timeout`).
const CMD_TIMEOUT_S: &str = "3";
/// Сколько UI-поток ждёт список за один опрос.
const LOAD_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

pub(super) fn is_open(st: &State) -> bool {
    st.kind != Kind::None
}

pub(super) fn max_scroll(shell: &Shell) -> f32 {
    if !radio_on(shell, shell.qmenu.kind) || shell.qmenu.rows.is_empty() {
        return 0.0;
    }
    let (_, view) = list_view();
    (shell.qmenu.rows.len() as f32 * ROW_H - view).max(0.0)
}

pub(super) fn on_tile(shell: &mut Shell, id: Tile) -> bool {
    let kind = match id {
        Tile::Wifi => Kind::Wifi,
        Tile::Bt => Kind::Bt,
        _ => return false,
    };
    shell.qmenu.kind = kind;
    shell.qmenu.scroll = 0.0;
    shell.qmenu.err.clear();
    shell.qmenu.rows.clear();
    shell.dirty |= super::D_SHADE;
    if !radio_on(shell, kind) {
        shell.qmenu.loading = false;
        return true;
    }
    shell.qmenu.loading = true;
    if std::env::var_os("N9_DUMP").is_some() {
        fill_demo(&mut shell.qmenu, kind);
    } else {
        refresh(shell);
    }
    true
}

pub(super) fn on_act(shell: &mut Shell, act: &Act) -> bool {
    match act {
        Act::MenuBack => {
            close(shell);
            true
        }
        Act::MenuToggle => {
            let kind = shell.qmenu.kind;
            match kind {
                Kind::Wifi => qs_net::toggle_wifi(shell),
                Kind::Bt => qs_dev::toggle_bt(shell),
                Kind::None => return true,
            }
            shell.qmenu.scroll = 0.0;
            shell.qmenu.err.clear();
            if !radio_on(shell, kind) {
                shell.qmenu.rows.clear();
                shell.qmenu.loading = false;
                return true;
            }
            shell.qmenu.rows.clear();
            shell.qmenu.loading = true;
            if std::env::var_os("N9_DUMP").is_some() {
                fill_demo(&mut shell.qmenu, kind);
            } else {
                refresh(shell);
            }
            true
        }
        Act::MenuRow(i) => {
            activate(shell, *i);
            true
        }
        _ => false,
    }
}

pub(super) fn draw(shell: &mut Shell, cv: &mut Cv, w: f32, dy: f32) {
    let c = shade::pal(shell);
    let x = PAD_X;
    let y0 = shade::QS_TILES;
    let width = (w - 2.0 * PAD_X).max(0.0);
    let title = match shell.qmenu.kind {
        Kind::Wifi => "Wi-Fi",
        Kind::Bt => "Bluetooth",
        Kind::None => return,
    };
    let enabled = radio_on(shell, shell.qmenu.kind);
    let (back_w, tog_w, tog_x, hh) = header_zones(width);
    cv.rr(x, y0, width, hh, 12.0, c.tile, 1.0);
    if matches!(shell.pressed, Some(Act::MenuBack)) {
        cv.rr(x, y0, back_w, hh, 12.0, BLACK, 0.08);
    }
    if matches!(shell.pressed, Some(Act::MenuToggle)) {
        cv.rr(x + tog_x, y0, tog_w, hh, 12.0, BLACK, 0.08);
    }
    cv.txt_fit(
        &mut shell.r.fonts.med,
        x + 12.0,
        y0 + hh / 2.0,
        14.0,
        "Назад",
        (back_w - 16.0).max(24.0),
        c.accent_d,
        1.0,
    );
    let title_w = (tog_x - back_w - 8.0).max(0.0);
    if title_w >= 24.0 {
        cv.txt_fit_c(
            &mut shell.r.fonts.med,
            x + back_w + 4.0 + title_w / 2.0,
            y0 + hh / 2.0,
            16.0,
            title,
            title_w,
            c.text,
            1.0,
        );
    }
    let pill_w = 48.0;
    let pill_h = 28.0;
    let pill_x = x + tog_x + (tog_w - pill_w) / 2.0;
    let pill_y = y0 + (hh - pill_h) / 2.0;
    cv.pill(pill_x, pill_y, pill_w, pill_h, if enabled { c.accent } else { c.border }, 1.0);
    let knob = if enabled { pill_x + pill_w - 14.0 } else { pill_x + 14.0 };
    cv.circle(knob, pill_y + pill_h / 2.0, 10.0, c.tile, 1.0);
    // Хиты не пересекаются: «Назад» слева, переключатель справа, оба ≥ 48.
    shell.hits_shade.push(Hit { x, y: y0 + dy, w: back_w, h: hh, act: Act::MenuBack });
    shell.hits_shade.push(Hit { x: x + tog_x, y: y0 + dy, w: tog_w, h: hh, act: Act::MenuToggle });

    let (list_top, list_h) = list_view();
    if let Some(msg) = status_line(shell) {
        let err_vis = enabled && shell.qmenu.rows.is_empty() && !shell.qmenu.err.is_empty();
        // ERROR из Material (#ffb4ab) рассчитан на тёмную подложку и на Breeze пропадает.
        let col = if err_vis {
            if shell.look.dark { ERROR } else { [0x93, 0x00, 0x0a] }
        } else {
            c.text2
        };
        // list_top уже ниже шапки. Ширина — не больше карточки, иначе «…» вылезает.
        cv.txt_fit(&mut shell.r.fonts.reg, x + 8.0, list_top + 24.0, 14.0, &msg, fit_w(width, 16.0), col, 1.0);
        return;
    }
    let icon = match shell.qmenu.kind {
        Kind::Bt => "bluetooth",
        _ => "wifi",
    };
    cv.set_clip(Some([x, list_top + dy, width, list_h]));
    for (i, row) in shell.qmenu.rows.iter().enumerate() {
        let y = list_top + i as f32 * ROW_H - shell.qmenu.scroll;
        let vis_top = y.max(list_top);
        let vis_bot = (y + ROW_H).min(list_top + list_h);
        let vis_h = vis_bot - vis_top;
        if vis_h < 1.0 {
            continue;
        }
        let card_h = ROW_H - 4.0;
        let (bd, bg) = if row.on { (c.accent, c.on) } else { (c.border, c.tile) };
        cv.rr(x, y, width, card_h, 10.0, bd, 1.0);
        cv.rr(x + 1.0, y + 1.0, (width - 2.0).max(0.0), (card_h - 2.0).max(0.0), 9.0, bg, 1.0);
        if matches!(shell.pressed, Some(Act::MenuRow(k)) if k == i as u16) {
            cv.rr(x, y, width, card_h, 10.0, BLACK, 0.08);
        }
        let ic = if row.on { c.accent_d } else { c.text2 };
        cv.ico(&mut shell.r.fonts, icon, x + 24.0, y + card_h / 2.0, 20.0, ic, 1.0);
        let mark = if row.on { 36.0 } else { 12.0 };
        let text_w = fit_w(width, 46.0 + mark);
        cv.txt_fit(&mut shell.r.fonts.med, x + 46.0, y + 16.0, 14.0, &row.title, text_w, c.text, 1.0);
        cv.txt_fit(&mut shell.r.fonts.reg, x + 46.0, y + 36.0, 12.0, &row.sub, fit_w(width, 58.0), c.text2, 1.0);
        if row.on {
            cv.ico(&mut shell.r.fonts, "check", x + width - 20.0, y + 16.0, 16.0, c.accent_d, 1.0);
        }
        // Частично видимая строка без 48 dp не получает хит — иначе зона меньше минимума.
        if vis_h >= 48.0 {
            shell.hits_shade.push(Hit { x, y: vis_top + dy, w: width, h: vis_h, act: Act::MenuRow(i as u16) });
        }
    }
    cv.set_clip(None);
}

pub(super) fn poll(shell: &mut Shell) -> bool {
    if !is_open(&shell.qmenu) || std::env::var_os("N9_DUMP").is_some() {
        return false;
    }
    let before = fingerprint(shell);
    let scroll0 = shell.qmenu.scroll;
    if !radio_on(shell, shell.qmenu.kind) {
        shell.qmenu.rows.clear();
        shell.qmenu.err.clear();
        shell.qmenu.loading = false;
        settle(shell);
    } else {
        refresh(shell);
    }
    fingerprint(shell) != before || shell.qmenu.scroll != scroll0
}

pub(super) fn demo(shell: &mut Shell, kind: Kind) {
    // Кадр должен показать список, а не «Выключено».
    match kind {
        Kind::Wifi => shell.st.wifi = true,
        Kind::Bt => shell.st.bt = true,
        Kind::None => {}
    }
    shell.qmenu.kind = kind;
    shell.qmenu.scroll = 0.0;
    fill_demo(&mut shell.qmenu, kind);
    shell.shade = 1.0;
}

fn close(shell: &mut Shell) {
    shell.qmenu.kind = Kind::None;
    shell.qmenu.rows.clear();
    shell.qmenu.err.clear();
    shell.qmenu.loading = false;
    shell.qmenu.scroll = 0.0;
}

fn fill_demo(st: &mut State, kind: Kind) {
    st.loading = false;
    st.err.clear();
    st.rows = match kind {
        Kind::Wifi => vec![
            Row { key: "Home_5G".into(), title: "Home_5G".into(), sub: "Подключено · 70%".into(), on: true },
            Row { key: "Guest".into(), title: "Guest".into(), sub: "Сигнал 40% · WPA2".into(), on: false },
            Row {
                key: "ОченьДлинноеИмяГостевойСетиКотороеНеВлезает".into(),
                title: "ОченьДлинноеИмяГостевойСетиКотороеНеВлезает".into(),
                sub: "Сигнал 12% · открытая".into(),
                on: false,
            },
        ],
        Kind::Bt => vec![
            Row { key: "AA:BB:CC:DD:EE:10".into(), title: "n9-buds".into(), sub: "Подключено".into(), on: true },
            Row { key: "AA:BB:CC:DD:EE:11".into(), title: "n9-watch".into(), sub: "AA:BB:CC:DD:EE:11".into(), on: false },
            Row {
                key: "AA:BB:CC:DD:EE:12".into(),
                title: "Колонка с очень длинным названием".into(),
                sub: "AA:BB:CC:DD:EE:12".into(),
                on: false,
            },
        ],
        Kind::None => vec![],
    };
}

fn radio_on(shell: &Shell, kind: Kind) -> bool {
    match kind {
        Kind::Wifi => shell.st.wifi,
        Kind::Bt => shell.st.bt,
        Kind::None => false,
    }
}

/// (ширина «Назад», ширина переключателя, x переключателя от левого края панели, высота шапки).
fn header_zones(panel_w: f32) -> (f32, f32, f32, f32) {
    let tog_x = (panel_w - TOG_W).max(0.0);
    (BACK_W, TOG_W, tog_x, HEADER_H)
}

fn list_view() -> (f32, f32) {
    let top = shade::QS_TILES + HEADER_H + 8.0;
    // Низ = SL_TOP-36, выше хита яркости (SL_TOP-22).
    let bottom = shade::SL_TOP - 36.0;
    (top, (bottom - top).max(ROW_H))
}

/// Ширина `txt_fit` внутри карточки. `used` — занятые края; результат не шире карточки.
fn fit_w(row_w: f32, used: f32) -> f32 {
    (row_w - used).clamp(0.0, row_w.max(0.0))
}

fn status_line(shell: &Shell) -> Option<String> {
    if shell.qmenu.kind == Kind::None {
        return None;
    }
    if !radio_on(shell, shell.qmenu.kind) {
        return Some("Выключено".into());
    }
    if !shell.qmenu.rows.is_empty() {
        return None;
    }
    if shell.qmenu.loading {
        return Some("Поиск…".into());
    }
    if !shell.qmenu.err.is_empty() {
        return Some(shell.qmenu.err.clone());
    }
    Some(match shell.qmenu.kind {
        Kind::Wifi => "Нет сетей".into(),
        Kind::Bt => "Нет устройств".into(),
        Kind::None => String::new(),
    })
}

fn settle(shell: &mut Shell) {
    let m = max_scroll(shell);
    if shell.qmenu.scroll > m || shell.qmenu.scroll < 0.0 {
        shell.qmenu.scroll = shell.qmenu.scroll.clamp(0.0, m);
    }
}

fn refresh(shell: &mut Shell) {
    // «Загрузка…» снимает `apply_loaded`, когда список из фона готов.
    match shell.qmenu.kind {
        Kind::Wifi => load_wifi(shell),
        Kind::Bt => load_bt(shell),
        Kind::None => {}
    }
    settle(shell);
}

/// Итог загрузки списка в рабочем потоке; `kind` — для какого меню (могли успеть переключить).
type Loaded = (Kind, Result<Vec<Row>, String>);

/// Чем будить главный цикл, когда список готов (тот же eventfd, что у других потоков).
static WAKE: std::sync::OnceLock<crate::dbus::Wake> = std::sync::OnceLock::new();

pub(super) fn set_wake(wake: crate::dbus::Wake) {
    let _ = WAKE.set(wake);
}

fn loader() -> Option<&'static Worker<Kind, Loaded>> {
    static W: std::sync::OnceLock<Option<Worker<Kind, Loaded>>> = std::sync::OnceLock::new();
    W.get_or_init(|| {
        Worker::start_notify(
            "n9-qsmenu",
            |kind| (kind, load_rows(kind)),
            || {
                if let Some(w) = WAKE.get() {
                    w()
                }
            },
        )
    })
    .as_ref()
}

/// Главный цикл проснулся: забрать список, не уложившийся в LOAD_WAIT, без нового запроса.
/// Возвращает, применён ли ответ.
pub(super) fn take_loaded(shell: &mut Shell) -> bool {
    if !is_open(&shell.qmenu) || std::env::var_os("N9_DUMP").is_some() {
        return false;
    }
    let Some(done) = loader().and_then(|w| w.take()) else { return false };
    let applied = apply_loaded(shell, done);
    if applied {
        settle(shell);
    }
    applied
}

/// Список для меню. Только рабочий поток: внешние команды.
fn load_rows(kind: Kind) -> Result<Vec<Row>, String> {
    match kind {
        Kind::Wifi => parse_wifi(&run_cmd("nmcli", &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "--rescan", "no"])?),
        Kind::Bt => {
            let text = run_cmd("bluetoothctl", &["devices"])?;
            // Сбой списка «Connected» не прячет известные устройства: просто никто не помечен.
            let connected = run_cmd("bluetoothctl", &["devices", "Connected"]).unwrap_or_default();
            Ok(parse_bt(&text, &connected))
        }
        Kind::None => Ok(Vec::new()),
    }
}

/// Запросить список в фоне и применить готовый. Не готов — строки и «Загрузка…» как были.
fn load(shell: &mut Shell, kind: Kind) {
    if std::env::var_os("N9_DUMP").is_some() {
        // кадр без опроса: прежнее поведение run_cmd
        apply_loaded(shell, (kind, Err("кадр без опроса".into())));
        return;
    }
    if let Some(done) = loader().and_then(|w| w.poll(kind, LOAD_WAIT)) {
        apply_loaded(shell, done);
    }
}

/// Готовый список в состояние меню. Ответ для другого меню (переключили) — отбросить.
/// Возвращает, применён ли ответ.
fn apply_loaded(shell: &mut Shell, (kind, res): Loaded) -> bool {
    if kind != shell.qmenu.kind {
        return false;
    }
    match res {
        Ok(rows) => {
            shell.qmenu.err.clear();
            shell.qmenu.rows = rows;
        }
        Err(e) => {
            shell.qmenu.err = e;
            shell.qmenu.rows.clear();
        }
    }
    shell.qmenu.loading = false;
    true
}

fn load_wifi(shell: &mut Shell) {
    if !shell.st.wifi {
        shell.qmenu.rows.clear();
        shell.qmenu.err.clear();
        shell.qmenu.loading = false;
        return;
    }
    load(shell, Kind::Wifi);
}

fn load_bt(shell: &mut Shell) {
    if !shell.st.bt {
        shell.qmenu.rows.clear();
        shell.qmenu.err.clear();
        shell.qmenu.loading = false;
        return;
    }
    load(shell, Kind::Bt);
}

fn activate(shell: &mut Shell, index: u16) {
    let Some(row) = shell.qmenu.rows.get(index as usize).cloned() else { return };
    if !radio_on(shell, shell.qmenu.kind) {
        return;
    }
    if std::env::var_os("N9_DUMP").is_some() {
        return;
    }
    match shell.qmenu.kind {
        Kind::Wifi => {
            if row.on {
                spawn_cmd("nmcli", &["connection", "down", "id", &row.key]);
            } else {
                spawn_cmd("nmcli", &["device", "wifi", "connect", &row.key]);
            }
        }
        Kind::Bt => {
            let verb = if row.on { "disconnect" } else { "connect" };
            spawn_cmd("bluetoothctl", &[verb, &row.key]);
        }
        Kind::None => return,
    }
    if let Some(r) = shell.qmenu.rows.get_mut(index as usize) {
        r.sub = if row.on { "Отключение…".into() } else { "Подключение…".into() };
    }
    shell.qmenu.loading = true;
}

fn spawn_cmd(bin: &str, args: &[&str]) {
    if std::env::var_os("N9_DUMP").is_some() {
        return;
    }
    crate::sys::spawn(bin, args);
}

fn run_cmd(bin: &str, args: &[&str]) -> Result<String, String> {
    if std::env::var_os("N9_DUMP").is_some() {
        return Err("кадр без опроса".into());
    }
    // `timeout`: зависший bluetoothd/NetworkManager не держит рабочий поток вечно.
    match std::process::Command::new("timeout")
        .arg(CMD_TIMEOUT_S)
        .arg(bin)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
    {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        // 124 — `timeout` прервал команду
        Ok(o) if o.status.code() == Some(124) => Err(format!("Нет ответа {bin}")),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            let out = String::from_utf8_lossy(&o.stdout);
            let src: std::borrow::Cow<'_, str> = if err.trim().is_empty() { out } else { err };
            Err(clip_msg(&src))
        }
        Err(_) => Err(format!("Нет ответа {bin}")),
    }
}

fn clip_msg(s: &str) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let line = line.strip_prefix("Error:").unwrap_or(line).trim();
    if line.is_empty() {
        return "Не удалось получить список".into();
    }
    let mut out: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        out.push('…');
    }
    out
}

fn fingerprint(shell: &Shell) -> (bool, String, Vec<(String, String, bool)>) {
    (
        shell.qmenu.loading,
        shell.qmenu.err.clone(),
        shell.qmenu.rows.iter().map(|r| (r.key.clone(), r.sub.clone(), r.on)).collect(),
    )
}

enum WifiParse {
    Junk,
    EmptySsid,
    Ap(Row, u32),
}

/// `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY`. Пустой вывод — пустой список, не паника.
/// Строка без полей сети (текст ошибки) — Err, чтобы вызывающий положил её в err.
fn parse_wifi(text: &str) -> Result<Vec<Row>, String> {
    let mut found: Vec<(Row, u32)> = Vec::new();
    let mut saw_valid = false;
    let mut saw_junk = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match wifi_line(line) {
            WifiParse::Junk => saw_junk = true,
            WifiParse::EmptySsid => saw_valid = true,
            WifiParse::Ap(row, sig) => {
                saw_valid = true;
                if let Some(slot) = found.iter_mut().find(|(r, _)| r.key == row.key) {
                    let replace = row.on || (!slot.0.on && sig > slot.1);
                    if replace {
                        *slot = (row, sig);
                    }
                } else {
                    found.push((row, sig));
                }
            }
        }
    }
    if found.is_empty() && !saw_valid && saw_junk {
        return Err("Не удалось разобрать список сетей".into());
    }
    found.sort_by(|a, b| b.0.on.cmp(&a.0.on).then(b.1.cmp(&a.1)).then(a.0.title.cmp(&b.0.title)));
    found.truncate(12);
    Ok(found.into_iter().map(|(r, _)| r).collect())
}

fn wifi_line(line: &str) -> WifiParse {
    let p = split_nm(line);
    if p.len() < 2 {
        return WifiParse::Junk;
    }
    let flag = p[0].trim();
    if !flag.is_empty() && flag != "*" {
        return WifiParse::Junk;
    }
    let ssid = p[1].trim();
    if ssid.is_empty() {
        return WifiParse::EmptySsid;
    }
    let sig_raw = p.get(2).map(|s| s.trim()).unwrap_or("");
    let sig = if sig_raw.is_empty() {
        None
    } else {
        match sig_raw.parse::<u32>() {
            Ok(n) => Some(n),
            Err(_) => return WifiParse::Junk,
        }
    };
    let sec = p.get(3).map(|s| s.trim()).unwrap_or("");
    let on = flag == "*";
    let sub = wifi_sub(on, sig, sec);
    let row = Row { key: ssid.to_string(), title: ssid.to_string(), sub, on };
    WifiParse::Ap(row, sig.unwrap_or(0))
}

fn wifi_sub(on: bool, sig: Option<u32>, sec: &str) -> String {
    let open = sec.is_empty() || sec == "--";
    match (on, sig, open) {
        (true, Some(n), _) => format!("Подключено · {n}%"),
        (true, None, _) => "Подключено".into(),
        (false, Some(n), true) => format!("Сигнал {n}% · открытая"),
        (false, Some(n), false) => format!("Сигнал {n}% · {sec}"),
        (false, None, true) => "Открытая".into(),
        (false, None, false) => sec.to_string(),
    }
}

fn parse_bt(text: &str, connected: &str) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for line in text.lines() {
        let Some((mac, name)) = bt_device(line) else { continue };
        if rows.iter().any(|r| r.key.eq_ignore_ascii_case(&mac)) {
            continue;
        }
        let on = connected.split_whitespace().any(|w| w.eq_ignore_ascii_case(&mac));
        let title = if name.is_empty() { mac.clone() } else { name };
        rows.push(Row {
            key: mac.clone(),
            title,
            sub: if on { "Подключено".into() } else { mac },
            on,
        });
    }
    rows.sort_by(|a, b| b.on.cmp(&a.on).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));
    rows.truncate(12);
    rows
}

fn bt_device(line: &str) -> Option<(String, String)> {
    let rest = line.trim().strip_prefix("Device ")?;
    // split_at паникует не на границе символа: мусор вроде «Device Привет…» отбрасываем.
    if rest.len() < 17 || !rest.is_char_boundary(17) {
        return None;
    }
    let (mac, tail) = rest.split_at(17);
    if !is_mac(mac) {
        return None;
    }
    if tail.chars().next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    Some((mac.to_string(), tail.trim().to_string()))
}

fn is_mac(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 17 {
        return false;
    }
    b.iter().enumerate().all(|(i, c)| {
        if i % 3 == 2 {
            *c == b':'
        } else {
            c.is_ascii_hexdigit()
        }
    })
}

/// nmcli -t экранирует `:` и `\` как `\:` и `\\`. Пустая строка — один пустой столбец, без паники.
fn split_nm(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                cur.push(next);
            }
        } else if ch == ':' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::super::{Act, Action, Shell, Tile};
    use super::*;

    struct DumpGuard {
        prev: Option<std::ffi::OsString>,
        _hold: crate::sys::EnvTestGuard,
    }

    impl DumpGuard {
        fn on() -> Self {
            let _hold = crate::sys::EnvTestGuard::acquire();
            let prev = std::env::var_os("N9_DUMP");
            std::env::set_var("N9_DUMP", "1");
            Self { prev, _hold }
        }
    }

    impl Drop for DumpGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var("N9_DUMP", v),
                None => std::env::remove_var("N9_DUMP"),
            }
        }
    }

    fn fresh() -> Shell {
        Shell::new(vec![], &crate::apps::Config::default())
    }

    #[test]
    fn nmcli_line_colon_empty_and_sort() {
        assert_eq!(split_nm(""), vec![String::new()]);
        assert_eq!(split_nm(r"*:Home\:5G:80:WPA2")[1], "Home:5G");
        assert!(parse_wifi("").unwrap().is_empty());
        assert!(parse_wifi("\n\n").unwrap().is_empty());
        assert!(parse_wifi(":").unwrap().is_empty());
        assert!(parse_wifi("*::20:WPA2").unwrap().is_empty(), "скрытый SSID не рисуем");
        assert!(parse_wifi("*").is_err());
        assert!(parse_wifi("\\").is_err());
        assert!(parse_wifi("Error: NetworkManager is not running.").is_err());

        let rows = parse_wifi("*:Home\\:5G:80:WPA2\n:Cafe:40:--\n:Cafe:10:WPA2\nnoise\n").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, "Home:5G");
        assert!(rows[0].on);
        assert_eq!(rows[0].sub, "Подключено · 80%");
        assert_eq!(rows[1].title, "Cafe");
        assert!(!rows[1].on);
        assert_eq!(rows[1].sub, "Сигнал 40% · открытая");

        let rows = parse_wifi(":B:80:WPA2\n*:A:10:WPA2\n:C:90:--\n").unwrap();
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), vec!["A", "C", "B"]);

        let rows = parse_wifi(r"*:A\\B:10:WPA2").unwrap();
        assert_eq!(rows[0].title, r"A\B");
    }

    #[test]
    fn bt_line_empty_and_connected_exact() {
        assert!(parse_bt("", "").is_empty());
        assert!(parse_bt("No default controller\nDevice ZZ\nDevice ЯЯЯЯЯЯЯЯЯЯЯЯЯЯЯЯЯЯЯЯ\n", "").is_empty());
        let rows = parse_bt(
            "Device AA:BB:CC:DD:EE:10 n9-buds\nDevice AA:BB:CC:DD:EE:11\nDevice AA:BB:CC:DD:EE:10 duplicate\n",
            "Device AA:BB:CC:DD:EE:10 n9-buds\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, "AA:BB:CC:DD:EE:10");
        assert!(rows[0].on);
        assert_eq!(rows[0].sub, "Подключено");
        assert_eq!(rows[1].title, "AA:BB:CC:DD:EE:11");
        assert!(!rows[1].on);
        // MAC короче не должен зажечь соседний адрес.
        let rows = parse_bt("Device AA:BB:CC:DD:EE:10 buds\n", "AA:BB:CC:DD:EE:1");
        assert!(!rows[0].on);
    }

    #[test]
    fn header_hits_and_row_height() {
        let w = 393.0 - 24.0;
        let (bw, tw, tx, h) = header_zones(w);
        assert!(bw >= 48.0 && tw >= 48.0 && h >= 48.0);
        assert!(bw <= tx, "назад и переключатель пересекаются");
        assert!(tx + tw <= w + 0.5);
        assert!(ROW_H >= 52.0);
        let dump_w = 1080.0 / 2.75 - 24.0;
        let (bw, tw, tx, _) = header_zones(dump_w);
        assert!(bw >= 48.0 && tw >= 48.0 && bw <= tx && tx + tw <= dump_w + 0.5);
    }

    #[test]
    fn placeholders_radio_loading_empty_error() {
        let mut s = fresh();
        s.qmenu.kind = Kind::Wifi;
        s.st.wifi = false;
        assert_eq!(status_line(&s).as_deref(), Some("Выключено"));
        s.st.wifi = true;
        s.qmenu.loading = true;
        assert_eq!(status_line(&s).as_deref(), Some("Поиск…"));
        s.qmenu.loading = false;
        assert_eq!(status_line(&s).as_deref(), Some("Нет сетей"));
        s.qmenu.err = "Нет ответа nmcli".into();
        assert_eq!(status_line(&s).as_deref(), Some("Нет ответа nmcli"));
        s.qmenu.rows.push(Row { key: "a".into(), title: "a".into(), sub: String::new(), on: false });
        assert!(status_line(&s).is_none());
        s.qmenu.kind = Kind::Bt;
        s.st.bt = true;
        s.qmenu.rows.clear();
        s.qmenu.err.clear();
        s.qmenu.loading = false;
        assert_eq!(status_line(&s).as_deref(), Some("Нет устройств"));
        s.st.bt = false;
        s.qmenu.rows.push(Row { key: "m".into(), title: "m".into(), sub: String::new(), on: true });
        assert_eq!(status_line(&s).as_deref(), Some("Выключено"));
    }

    #[test]
    fn short_tap_opens_menu_without_toggle() {
        let _g = DumpGuard::on();
        let mut s = fresh();
        s.st.wifi = true;
        assert!(on_tile(&mut s, Tile::Wifi));
        assert!(s.take_actions().is_empty(), "открытие меню не переключает радио");
        assert!(s.st.wifi);
        assert_eq!(s.qmenu.kind, Kind::Wifi);
        assert!((2..=3).contains(&s.qmenu.rows.len()));
        assert!(s.qmenu.rows.iter().any(|r| r.on));
        assert!(on_act(&mut s, &Act::MenuToggle));
        assert!(!s.st.wifi);
        assert!(s.qmenu.rows.is_empty(), "выключенное радио не держит список");
        assert!(matches!(s.take_actions().last(), Some(Action::SetWifi(false))));
        assert!(on_act(&mut s, &Act::MenuBack));
        assert!(!is_open(&s.qmenu));
    }

    #[test]
    fn demo_fills_rows_and_back_closes() {
        let _g = DumpGuard::on();
        let mut s = fresh();
        s.st.wifi = false;
        s.st.bt = false;
        demo(&mut s, Kind::Wifi);
        assert!(is_open(&s.qmenu));
        assert!(s.st.wifi);
        assert!((2..=3).contains(&s.qmenu.rows.len()));
        assert!(s.qmenu.rows.iter().any(|r| r.on));
        assert!(on_act(&mut s, &Act::MenuBack));
        assert!(!is_open(&s.qmenu));
        assert!(s.qmenu.rows.is_empty());

        demo(&mut s, Kind::Bt);
        assert!(is_open(&s.qmenu));
        assert!(s.st.bt);
        assert!((2..=3).contains(&s.qmenu.rows.len()));
        assert!(s.qmenu.rows.iter().all(|r| is_mac(&r.key)));
        assert!(on_act(&mut s, &Act::MenuBack));
        assert!(!is_open(&s.qmenu));
    }

    #[test]
    fn radio_off_row_does_not_enable() {
        let _g = DumpGuard::on();
        let mut s = fresh();
        assert!(on_tile(&mut s, Tile::Wifi));
        assert!(is_open(&s.qmenu));
        assert!(s.qmenu.rows.is_empty());
        assert!(!s.qmenu.loading);
        assert_eq!(status_line(&s).as_deref(), Some("Выключено"));
        s.qmenu.rows.push(Row { key: "Cafe".into(), title: "Cafe".into(), sub: "x".into(), on: false });
        assert!(on_act(&mut s, &Act::MenuRow(0)));
        assert!(!s.st.wifi);
        assert!(s.take_actions().is_empty());
        assert_eq!(s.qmenu.rows[0].sub, "x");

        assert!(on_tile(&mut s, Tile::Bt));
        assert!(s.qmenu.rows.is_empty());
        s.qmenu.rows.push(Row { key: "AA:BB:CC:DD:EE:10".into(), title: "buds".into(), sub: "z".into(), on: false });
        assert!(on_act(&mut s, &Act::MenuRow(0)));
        assert!(!s.st.bt);
        assert!(s.take_actions().is_empty());
        assert_eq!(s.qmenu.rows[0].sub, "z");
    }

    #[test]
    fn row_in_dump_does_not_connect() {
        let _g = DumpGuard::on();
        let mut s = fresh();
        demo(&mut s, Kind::Wifi);
        let sub = s.qmenu.rows[0].sub.clone();
        assert!(s.qmenu.rows[0].on);
        assert!(on_act(&mut s, &Act::MenuRow(0)));
        assert_eq!(s.qmenu.rows[0].sub, sub);
        assert!(s.st.wifi);
        assert!(s.take_actions().is_empty());
        demo(&mut s, Kind::Bt);
        let sub = s.qmenu.rows[0].sub.clone();
        assert!(on_act(&mut s, &Act::MenuRow(0)));
        assert_eq!(s.qmenu.rows[0].sub, sub);
        assert!(s.take_actions().is_empty());
    }

    #[test]
    fn loaded_list_applies_only_to_its_menu() {
        let mut s = fresh();
        s.st.wifi = true;
        s.qmenu.kind = Kind::Wifi;
        s.qmenu.loading = true;
        let row = Row { key: "Дом".into(), title: "Дом".into(), sub: String::new(), on: true };
        // меню переключили на Bluetooth, пока грузился Wi-Fi: чужой ответ не применяем
        assert!(!apply_loaded(&mut s, (Kind::Bt, Ok(vec![row.clone()]))));
        assert!(s.qmenu.rows.is_empty() && s.qmenu.loading);
        assert!(apply_loaded(&mut s, (Kind::Wifi, Ok(vec![row]))));
        assert_eq!(s.qmenu.rows.len(), 1);
        assert!(!s.qmenu.loading && s.qmenu.err.is_empty());
        assert!(apply_loaded(&mut s, (Kind::Wifi, Err("Нет ответа nmcli".into()))));
        assert!(s.qmenu.rows.is_empty());
        assert_eq!(s.qmenu.err, "Нет ответа nmcli");
    }

    #[test]
    fn poll_skips_when_closed_or_dump() {
        let _g = DumpGuard::on();
        let mut s = fresh();
        s.st.wifi = true;
        assert!(!poll(&mut s));
        s.qmenu.kind = Kind::Wifi;
        s.qmenu.loading = true;
        s.qmenu.rows.push(Row { key: "keep".into(), title: "keep".into(), sub: "x".into(), on: true });
        assert!(!poll(&mut s));
        assert_eq!(s.qmenu.rows.len(), 1);
        assert_eq!(s.qmenu.rows[0].key, "keep");
        assert!(s.qmenu.loading);
        assert!(s.qmenu.err.is_empty());
    }

    #[test]
    fn scroll_clamps_when_radio_off() {
        let mut s = fresh();
        s.qmenu.kind = Kind::Wifi;
        s.st.wifi = true;
        s.qmenu.scroll = 400.0;
        for i in 0..12 {
            s.qmenu.rows.push(Row { key: i.to_string(), title: i.to_string(), sub: String::new(), on: false });
        }
        assert!(max_scroll(&s) > 0.0);
        assert!(max_scroll(&s) < 400.0);
        s.st.wifi = false;
        assert_eq!(max_scroll(&s), 0.0);
    }

    #[test]
    fn list_status_under_header() {
        let (top, compact_h) = list_view();
        assert!((top - (shade::QS_TILES + HEADER_H + 8.0)).abs() < 0.01);
        assert!((top + compact_h - (shade::SL_TOP - 36.0)).abs() < 0.01);
        // «Поиск…» / ошибка / «Нет сетей»: центр на list_top+24, кегль 14, line_h = round(14*1.35).
        let status_top = top + 24.0 - 19.0 / 2.0;
        assert!(status_top >= shade::QS_TILES + HEADER_H);

        let row_w = 1080.0 / 2.75 - 24.0;
        for used in [16.0, 46.0 + 12.0, 46.0 + 36.0, 58.0] {
            let fw = fit_w(row_w, used);
            assert!(fw <= row_w);
            assert!((fw - (row_w - used)).abs() < 0.01);
        }
        assert_eq!(fit_w(30.0, 46.0), 0.0);
    }
}
