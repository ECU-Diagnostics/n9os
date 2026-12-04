//! n9-dialer — телефон (вкладки) и окно вызова app_id `n9-callui`.
//! `--daemon` смотрит ModemManager и открывает окно входящего.
//! Пока на телефоне KDE, демон не ставят: он пересёкся бы с org.kde.telephony.
//! `--no-incoming` глушит входящие (тесты и переходный период).

use n9_dialer::call::{Cmd, Direction, Engine, MmState, Phase, UserCmd};
use n9_dialer::canvas::{Gfx, Ptr};
use n9_dialer::dump;
use n9_dialer::mm::Modem;
use n9_dialer::ring::{CallRoute, Ringer};
use n9_dialer::store::{format_number, CallDir, LogEntry, Store};
use n9_dialer::ui_call::{CallGesture, InCallAction, InCallUi, IncomingUi};
use n9_dialer::ui_lists::{ListAction, ListsUi, NavItem, Tab};
use n9_dialer::ui_pad::{self, PadAction, PadUi};
use n9_dialer::win::{Host, UiApp, WindowOpts};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut daemon = false;
    let mut callui = false;
    let mut no_incoming = false;
    let mut place: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--daemon" => daemon = true,
            "--callui" => callui = true,
            "--no-incoming" => no_incoming = true,
            "--call" => {
                let Some(n) = args.next() else {
                    eprintln!("n9-dialer: --call требует номер");
                    std::process::exit(2);
                };
                if let Err(e) = check_place_number(&n) {
                    eprintln!("n9-dialer: {e}");
                    std::process::exit(2);
                }
                place = Some(n);
            }
            "-h" | "--help" => {
                eprintln!(
                    "n9-dialer [--daemon] [--callui] [--no-incoming] [--call НОМЕР]\n\
                     N9_DUMP=кадр.png N9_SCREEN=keypad|long|recents|contacts|favorites|incoming|incoming-lock|dialing|ringing|incall|held|muted|waiting|ended|busy|failed|dtmf\n\
                     --call открывает n9-callui и набирает номер. На телефоне не включать, пока жива телефония KDE."
                );
                return;
            }
            other => {
                eprintln!("n9-dialer: неизвестный аргумент {other}");
                std::process::exit(2);
            }
        }
    }

    if let Ok(path) = std::env::var("N9_DUMP") {
        if let Err(e) = dump_screen(Path::new(&path)) {
            eprintln!("n9-dialer: кадр: {e}");
            std::process::exit(1);
        }
        return;
    }

    if daemon && place.is_some() {
        eprintln!("n9-dialer: --call и --daemon вместе нельзя");
        std::process::exit(2);
    }
    if let Some(number) = place {
        if !claim_call_name() {
            eprintln!("n9-dialer: окно вызова уже открыто");
            std::process::exit(1);
        }
        run_ui(true, no_incoming, Some(number));
    } else if daemon {
        run_daemon(no_incoming);
    } else if callui {
        if !claim_call_name() {
            return;
        }
        run_ui(true, no_incoming, None);
    } else {
        let owns = claim_call_name();
        run_ui(false, no_incoming || !owns, None);
    }
}

/// Номер для `--call`: экстренный `112` и обычный набор. USSD сюда не входит.
fn check_place_number(raw: &str) -> Result<(), String> {
    let s = raw.trim();
    let n = s.chars().count();
    if !(2..=20).contains(&n) {
        return Err("номер для --call: от 2 до 20 знаков".into());
    }
    if !s.chars().all(|c| c.is_ascii_digit() || c == '+' || c == '*' || c == '#') {
        return Err("номер для --call: только цифры, +, * и #".into());
    }
    if ui_pad::is_ussd(s) {
        return Err("USSD через --call не набирается".into());
    }
    Ok(())
}

fn dump_screen(path: &Path) -> Result<(), String> {
    let screen = std::env::var("N9_SCREEN").unwrap_or_else(|_| "keypad".into());
    dump::render_png(path, |g| {
        if n9_dialer::ui_call::draw_named(&screen, g) {
            return;
        }
        match screen.as_str() {
        "recents" => {
            let store = Store::demo();
            let mut ui = ListsUi::new();
            ui.tab = Tab::Recents;
            ui.draw(g, &store);
        }
        "contacts" => {
            let store = Store::demo();
            let mut ui = ListsUi::new();
            ui.tab = Tab::Contacts;
            ui.draw(g, &store);
        }
        "favorites" => {
            let store = Store::demo();
            let mut ui = ListsUi::new();
            ui.tab = Tab::Favorites;
            ui.draw(g, &store);
        }
        "long" => {
            let mut pad = PadUi::new();
            pad.digits = "0555010203555010203999".into();
            pad.draw(g);
        }
        _ => {
            let mut pad = PadUi::new();
            pad.digits = "0555010203".into();
            pad.draw(g);
        }
        }
    })
}

fn mono_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn unix_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn claim_call_name() -> bool {
    let Ok(conn) = zbus::blocking::Connection::session() else {
        return false;
    };
    if conn.request_name("org.n9.CallUi").is_err() {
        return false;
    }
    Box::leak(Box::new(conn));
    true
}

/// Имя демона на сессионной шине: пока оно занято, журнал и «Пропущенный» пишет только демон.
const DAEMON_NAME: &str = "org.n9.DialerDaemon";

fn callui_present() -> bool {
    name_present("org.n9.CallUi")
}

fn name_present(wk: &str) -> bool {
    let Ok(conn) = zbus::blocking::Connection::session() else {
        return false;
    };
    let Ok(bus) = zbus::blocking::fdo::DBusProxy::new(&conn) else {
        return false;
    };
    let Ok(name) = zbus::names::WellKnownName::try_from(wk) else {
        return false;
    };
    bus.name_has_owner(zbus::names::BusName::WellKnown(name))
        .unwrap_or(false)
}

fn spawn_callui() {
    if callui_present() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    match std::process::Command::new(exe)
        .arg("--callui")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => eprintln!("n9-dialer: входящий, открываю n9-callui"),
        Err(e) => eprintln!("n9-dialer: не открыл окно вызова: {e}"),
    }
}

fn connect_retry() -> Modem {
    loop {
        match Modem::connect() {
            Ok(m) => return m,
            Err(e) => {
                eprintln!("n9-dialer: модем недоступен ({e}), повтор через 3 с");
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    }
}

fn run_daemon(no_incoming: bool) {
    if no_incoming {
        eprintln!("n9-dialer: демон с --no-incoming, окно входящего не открываю");
    } else {
        eprintln!("n9-dialer: демон слушает ModemManager (окно только на входящий)");
    }
    // Окно (n9-callui) видит тот же конец вызова: без этого имени запись в журнале и
    // уведомление о пропущенном задваивались бы.
    match zbus::blocking::Connection::session() {
        Ok(conn) => match conn.request_name(DAEMON_NAME) {
            Ok(()) => {
                Box::leak(Box::new(conn));
            }
            Err(e) => eprintln!("n9-dialer: имя {DAEMON_NAME}: {e}"),
        },
        Err(e) => eprintln!("n9-dialer: нет сессионной шины: {e}"),
    }
    let mut modem = connect_retry();
    let mut engine = Engine::new();
    let mut store = Store::open();
    let mut watch = n9_dialer::respawn::CalluiWatch::new();
    let mut logged_end = false;
    loop {
        let _ = modem.wait_changed(1000);
        let snaps = match modem.list_calls() {
            Ok(s) => s,
            Err(e) => {
                // ModemManager перезапустился (или модем сменил путь): старый клиент держит
                // мёртвый путь модема навсегда, поэтому соединение создаётся заново.
                eprintln!("n9-dialer: модем пропал ({e}), переподключаюсь");
                std::thread::sleep(Duration::from_secs(1));
                modem = connect_retry();
                continue;
            }
        };
        if absorb_snapshot(&modem, &mut engine, &mut store, &snaps).is_err() {
            eprintln!("n9-dialer: команда модема не прошла");
        }
        if matches!(engine.phase, Phase::Ended { .. }) {
            if !logged_end {
                record_ended(&mut store, &engine.phase, !no_incoming);
                logged_end = true;
            }
        } else {
            logged_end = false;
        }
        // Окно открывается на входящий и заново, если упало посреди входящего/разговора.
        if !no_incoming && watch.should_spawn(&engine.phase, mono_ms(), callui_present) {
            spawn_callui();
        }
    }
}

/// Снимок → команды модема и журнал заблокированных. Номер в stderr не пишется.
fn absorb_snapshot(modem: &Modem, engine: &mut Engine, store: &mut Store, snaps: &[n9_dialer::call::CallSnap]) -> Result<(), String> {
    let cmds = engine.on_snapshot(snaps, mono_ms());
    let applied = apply(modem, engine, &cmds);
    journal_blocked(store, engine);
    applied
}

fn journal_blocked(store: &mut Store, engine: &mut Engine) {
    for number in engine.take_blocked() {
        let name = store.lookup(&number);
        store.push_call(LogEntry {
            number,
            name,
            dir: CallDir::Blocked,
            ts_ms: unix_ms(),
            duration_s: 0,
        });
    }
}

fn apply(modem: &Modem, engine: &mut Engine, cmds: &[Cmd]) -> Result<(), String> {
    for c in cmds {
        match c {
            Cmd::CreateCall { number } => {
                let path = modem.place_call(number)?;
                if let Phase::Outgoing { path: slot, .. } = &mut engine.phase {
                    *slot = path;
                }
            }
            Cmd::Start { path } => modem.start(path)?,
            Cmd::Accept { path } => modem.accept(path)?,
            Cmd::Hangup { path } => modem.hangup(path)?,
            Cmd::SendDtmf { path, tones } => modem.send_dtmf(path, tones)?,
            Cmd::HoldAndAccept => modem.hold_and_accept()?,
            Cmd::ReleaseAndAccept => {
                modem.hangup_and_accept()?;
            }
            Cmd::Hold | Cmd::Unhold | Cmd::Swap => {
                modem.hold_and_accept()?;
            }
            Cmd::Speaker(on) => {
                let want = *on;
                if let Err(e) = CallRoute::set_speaker(want) {
                    eprintln!("n9-dialer: динамик через n9-callaudiod: {e}");
                    // Кнопка не должна показывать то, чего нет на самом деле.
                    engine.speaker = !want;
                }
            }
            Cmd::MuteMic(on) => {
                if let Err(e) = CallRoute::set_mute(*on) {
                    eprintln!("n9-dialer: микрофон через n9-callaudiod: {e}");
                    engine.muted = !*on;
                }
            }
        }
    }
    Ok(())
}

struct App {
    store: Store,
    lists: ListsUi,
    pad: PadUi,
    show_pad: bool,
    engine: Engine,
    modem: Option<Modem>,
    ringer: Ringer,
    /// org.n9.Power1 RingerSilence: глушит мелодию до конца этого входящего.
    silence: Arc<AtomicBool>,
    ring_held: bool,
    incoming: IncomingUi,
    incall: InCallUi,
    no_incoming: bool,
    call_only: bool,
    toast: String,
    logged_end: bool,
    last_sec: u32,
}

impl App {
    fn new(call_only: bool, no_incoming: bool) -> Self {
        let modem = match Modem::connect() {
            Ok(m) => Some(m),
            Err(e) => {
                eprintln!("n9-dialer: модем недоступен: {e}");
                None
            }
        };
        let silence = Arc::new(AtomicBool::new(false));
        let _silence_ready = n9_dialer::ring::spawn_silence_watch(silence.clone());
        Self {
            store: Store::open(),
            lists: ListsUi::new(),
            pad: PadUi::new(),
            show_pad: false,
            engine: Engine::new(),
            modem,
            ringer: Ringer::new(),
            silence,
            ring_held: false,
            incoming: IncomingUi::demo(),
            incall: InCallUi::demo(),
            no_incoming,
            call_only,
            toast: String::new(),
            logged_end: false,
            last_sec: 0,
        }
    }

    fn sync_views(&mut self) {
        let number = self.engine.number().unwrap_or("").to_string();
        let name = if number.is_empty() { String::new() } else { self.store.lookup(&number) };
        let shown_name = if name.is_empty() { number.clone() } else { name };
        self.incoming.name = shown_name.clone();
        self.incoming.number = number.clone();
        self.incall.name = shown_name;
        self.incall.number = number;
        self.incall.elapsed_s = self.engine.elapsed_s(mono_ms());
        self.incall.muted = self.engine.muted;
        self.incall.speaker = self.engine.speaker;
        self.incall.held = self.engine.held();
        self.incall.dtmf_open = self.engine.dtmf_open;
        self.incall.other = self.engine.other_call().map(|(_, n)| {
            let name = self.store.lookup(n);
            if name.is_empty() { n.to_string() } else { name }
        });
        self.incoming.waiting = matches!(
            self.engine.phase,
            Phase::Incoming { waiting_over_active: true, .. }
        );
        match &self.engine.phase {
            Phase::Outgoing { state, .. } => {
                self.incall.set_phase_caption(
                    matches!(state, MmState::Dialing),
                    matches!(state, MmState::RingingOut),
                );
            }
            _ => self.incall.set_phase_caption(false, false),
        }
    }

    fn poll_modem(&mut self, host: &mut Host) {
        if self.modem.is_none() {
            self.modem = Modem::connect().ok();
        }
        let Some(modem) = self.modem.as_ref() else {
            host.step_ms = 2000;
            return;
        };
        let snaps = match modem.list_calls() {
            Ok(s) => s,
            Err(_) => {
                self.modem = None;
                host.step_ms = 2000;
                return;
            }
        };
        let before = self.engine.phase.clone();
        if absorb_snapshot(modem, &mut self.engine, &mut self.store, &snaps).is_err() {
            self.toast = "Команда модема не прошла".into();
            eprintln!("n9-dialer: команда модема не прошла");
            host.dirty = true;
        }
        self.on_phase(host, &before);
    }

    fn on_phase(&mut self, host: &mut Host, before: &Phase) {
        let now = mono_ms();
        let sec = self.engine.elapsed_s(now);
        if &self.engine.phase != before || sec != self.last_sec {
            host.dirty = true;
        }
        self.last_sec = sec;
        let live = self.engine.is_live();
        host.step_ms = if live { 250 } else { 1000 };

        let incoming = matches!(self.engine.phase, Phase::Incoming { .. });
        if !incoming {
            self.ring_held = false;
            self.silence.store(false, Ordering::SeqCst);
        } else if self.silence.swap(false, Ordering::SeqCst) {
            self.ring_held = true;
        }
        let show_in = incoming && !self.no_incoming && !self.ring_held;
        if show_in {
            self.ringer.start();
        } else {
            self.ringer.stop();
        }

        if matches!(self.engine.phase, Phase::Ended { .. }) {
            if !self.logged_end {
                // Демон жив — он уже записал этот вызов и показал «Пропущенный».
                if !name_present(DAEMON_NAME) {
                    record_ended(&mut self.store, &self.engine.phase, !self.no_incoming);
                }
                self.logged_end = true;
                host.dirty = true;
            }
        } else {
            self.logged_end = false;
        }

        if self.call_only && matches!(self.engine.phase, Phase::Idle | Phase::Ended { .. }) && before != &self.engine.phase
        {
            if matches!(before, Phase::Incoming { .. } | Phase::Outgoing { .. } | Phase::Active { .. }) {
                host.quit = true;
            }
        }
        self.sync_views();
    }

    fn user(&mut self, host: &mut Host, cmd: UserCmd) {
        let before = self.engine.phase.clone();
        let cmds = self.engine.on_user(cmd, mono_ms());
        if let Some(m) = self.modem.as_ref() {
            if let Err(e) = apply(m, &mut self.engine, &cmds) {
                self.toast = e;
                eprintln!("n9-dialer: команда не прошла");
                if matches!(self.engine.phase, Phase::Outgoing { ref path, .. } if path.is_empty()) {
                    self.engine.cancel_to_idle();
                }
            }
        } else if !cmds.is_empty() {
            self.toast = "Нет модема".into();
            self.engine.cancel_to_idle();
        }
        host.dirty = true;
        self.on_phase(host, &before);
    }

    fn dial_pad(&mut self, host: &mut Host) {
        let n = self.pad.digits.trim().to_string();
        if n.is_empty() {
            return;
        }
        if ui_pad::is_ussd(&n) {
            self.toast = clip_toast(&ussd_reply(self.modem.as_ref(), &n));
            host.dirty = true;
        } else {
            self.user(host, UserCmd::Dial(n));
        }
    }

    fn list_action(&mut self, host: &mut Host, action: ListAction) {
        match action {
            ListAction::Call(n) => {
                if ui_pad::is_ussd(&n) {
                    self.toast = clip_toast(&ussd_reply(self.modem.as_ref(), &n));
                    host.dirty = true;
                } else {
                    self.user(host, UserCmd::Dial(n));
                }
            }
            ListAction::Nav(NavItem::Pad) => {
                self.show_pad = true;
                host.dirty = true;
            }
            ListAction::Nav(NavItem::Favorites) => {
                self.lists.tab = Tab::Favorites;
                host.dirty = true;
            }
            ListAction::Nav(NavItem::Recents) => {
                self.lists.tab = Tab::Recents;
                host.dirty = true;
            }
            ListAction::Nav(NavItem::Contacts) => {
                self.lists.tab = Tab::Contacts;
                host.dirty = true;
            }
            ListAction::Block(n) => {
                match n9_dialer::block::block(&n) {
                    Ok(()) => self.toast = "Номер в чёрном списке".into(),
                    Err(e) => {
                        eprintln!("n9-dialer: чёрный список: {e}");
                        self.toast = "Не удалось заблокировать".into();
                    }
                }
                host.dirty = true;
            }
            ListAction::Unblock(n) => {
                match n9_dialer::block::unblock(&n) {
                    Ok(()) => self.toast = "Номер снят с чёрного списка".into(),
                    Err(e) => {
                        eprintln!("n9-dialer: чёрный список: {e}");
                        self.toast = "Не удалось снять блок".into();
                    }
                }
                host.dirty = true;
            }
            ListAction::Copy(n) => {
                self.toast = if copy_clip(&n) {
                    "Номер скопирован".into()
                } else {
                    "Не удалось скопировать".into()
                };
                host.dirty = true;
            }
            ListAction::None => host.dirty = true,
        }
    }

    fn incall_action(&mut self, host: &mut Host, action: InCallAction) {
        match action {
            InCallAction::Mute => self.user(host, UserCmd::ToggleMute),
            InCallAction::Speaker => self.user(host, UserCmd::ToggleSpeaker),
            InCallAction::Keypad => self.user(host, UserCmd::ToggleDtmf),
            InCallAction::Hold => self.user(host, UserCmd::ToggleHold),
            InCallAction::Swap => self.user(host, UserCmd::Swap),
            InCallAction::Hangup => self.user(host, UserCmd::Hangup),
            InCallAction::Digit(c) => {
                self.incall.tones.push(c);
                self.user(host, UserCmd::SendDtmf(c));
            }
            InCallAction::None => {}
        }
    }

    fn overlay(&self) -> Overlay {
        match &self.engine.phase {
            Phase::Incoming { .. } if !self.no_incoming => Overlay::Incoming,
            Phase::Outgoing { .. } | Phase::Active { .. } => Overlay::InCall,
            _ => {
                if self.show_pad {
                    Overlay::Pad
                } else {
                    Overlay::Lists
                }
            }
        }
    }
}

enum Overlay {
    Lists,
    Pad,
    Incoming,
    InCall,
}

impl UiApp for App {
    fn draw(&mut self, g: &mut Gfx) {
        self.sync_views();
        match self.overlay() {
            Overlay::Incoming => self.incoming.draw(g),
            Overlay::InCall => self.incall.draw(g),
            Overlay::Pad => self.pad.draw(g),
            Overlay::Lists => self.lists.draw(g, &self.store),
        }
        if !self.toast.is_empty() {
            let w = g.w_dp();
            g.round_rect(24.0, 48.0, w - 48.0, 40.0, 16.0, n9_dialer::theme::TILE);
            g.text_center(w / 2.0, 56.0, &self.toast, 14.0, n9_dialer::theme::ERROR);
        }
    }

    fn pointer(&mut self, host: &mut Host, p: Ptr, x: f32, y: f32) {
        self.toast.clear();
        match self.overlay() {
            Overlay::Incoming => match self.incoming.pointer(p, x, y) {
                CallGesture::Answer => self.user(host, UserCmd::Accept),
                CallGesture::ReleaseAnswer => self.user(host, UserCmd::AcceptReleasing),
                CallGesture::Reject => self.user(host, UserCmd::Reject),
                CallGesture::None => host.dirty = true,
            },
            Overlay::InCall => match self.incall.pointer(p, x, y) {
                InCallAction::Mute => self.user(host, UserCmd::ToggleMute),
                InCallAction::Speaker => self.user(host, UserCmd::ToggleSpeaker),
                InCallAction::Keypad => self.user(host, UserCmd::ToggleDtmf),
                InCallAction::Hold => self.user(host, UserCmd::ToggleHold),
                InCallAction::Swap => self.user(host, UserCmd::Swap),
                InCallAction::Hangup => self.user(host, UserCmd::Hangup),
                InCallAction::Digit(c) => {
                    self.incall.tones.push(c);
                    self.user(host, UserCmd::SendDtmf(c));
                }
                InCallAction::None => {
                    if p != Ptr::Move {
                        host.dirty = true;
                    }
                }
            },
            Overlay::Pad => match self.pad.pointer(p, x, y) {
                PadAction::Call => self.dial_pad(host),
                PadAction::Nav(NavItem::Favorites) => {
                    self.show_pad = false;
                    self.lists.tab = Tab::Favorites;
                    host.dirty = true;
                }
                PadAction::Nav(NavItem::Recents) => {
                    self.show_pad = false;
                    self.lists.tab = Tab::Recents;
                    host.dirty = true;
                }
                PadAction::Nav(NavItem::Contacts) => {
                    self.show_pad = false;
                    self.lists.tab = Tab::Contacts;
                    host.dirty = true;
                }
                PadAction::Nav(NavItem::Pad) => {}
                PadAction::Ussd(code) => {
                    self.toast = clip_toast(&ussd_reply(self.modem.as_ref(), &code));
                    host.dirty = true;
                }
                PadAction::Digit(_) | PadAction::Backspace | PadAction::None => host.dirty = true,
            },
            Overlay::Lists => {
                let action = self.lists.pointer(p, x, y, &self.store);
                self.list_action(host, action);
            }
        }
    }

    fn secondary(&mut self, host: &mut Host, x: f32, y: f32) {
        if matches!(self.overlay(), Overlay::Lists) {
            let action = self.lists.secondary(x, y, &self.store);
            self.list_action(host, action);
        }
    }

    fn hold(&mut self, host: &mut Host, x: f32, y: f32) {
        if matches!(self.overlay(), Overlay::Lists) {
            let action = self.lists.hold(x, y, &self.store);
            self.list_action(host, action);
        }
    }

    fn key_text(&mut self, host: &mut Host, text: &str) {
        match self.overlay() {
            Overlay::Pad => {
                let mut any = false;
                for c in text.chars() {
                    any |= self.pad.on_char(c);
                }
                if any {
                    host.dirty = true;
                }
            }
            Overlay::InCall => {
                let action = self.incall.on_key(text);
                self.incall_action(host, action);
            }
            Overlay::Incoming | Overlay::Lists => {}
        }
    }

    fn key_sym(&mut self, host: &mut Host, sym: &str) {
        match self.overlay() {
            Overlay::Incoming => match self.incoming.on_key(sym) {
                CallGesture::Answer => self.user(host, UserCmd::Accept),
                CallGesture::ReleaseAnswer => self.user(host, UserCmd::AcceptReleasing),
                CallGesture::Reject => self.user(host, UserCmd::Reject),
                CallGesture::None => {}
            },
            Overlay::InCall => {
                let action = self.incall.on_key(sym);
                self.incall_action(host, action);
            }
            Overlay::Pad => match self.pad.on_sym(sym) {
                PadAction::Call => self.dial_pad(host),
                PadAction::Backspace | PadAction::None => host.dirty = true,
                PadAction::Digit(_) | PadAction::Nav(_) | PadAction::Ussd(_) => host.dirty = true,
            },
            Overlay::Lists => {}
        }
    }

    fn scroll(&mut self, host: &mut Host, dy: f32) {
        if matches!(self.overlay(), Overlay::Lists) {
            self.lists.on_scroll(dy);
            host.dirty = true;
        }
    }

    fn tick(&mut self, host: &mut Host) {
        self.poll_modem(host);
    }
}

fn record_ended(store: &mut Store, phase: &Phase, notify: bool) {
    let Phase::Ended {
        number,
        direction,
        started_ms,
        ended_ms,
        missed,
    } = phase
    else {
        return;
    };
    let duration = if *missed {
        0
    } else {
        ended_ms.saturating_sub(*started_ms) / 1000
    };
    let dir = if *missed {
        CallDir::Missed
    } else if *direction == Direction::Incoming {
        CallDir::In
    } else {
        CallDir::Out
    };
    let name = store.lookup(number);
    store.push_call(LogEntry {
        number: number.clone(),
        name: name.clone(),
        dir,
        ts_ms: unix_ms(),
        duration_s: duration as u32,
    });
    if *missed && notify {
        let note = n9_dialer::missed::build(&name, &format_number(number));
        match n9_dialer::missed::MissedNotifier::session() {
            Ok(mut n) => {
                if let Err(e) = n.push(&note) {
                    eprintln!("n9-dialer: уведомление о пропущенном не ушло: {e}");
                }
            }
            Err(e) => eprintln!("n9-dialer: уведомления недоступны: {e}"),
        }
    }
}

fn ussd_reply(modem: Option<&Modem>, code: &str) -> String {
    let Some(m) = modem else {
        return "Нет модема".into();
    };
    match m.ussd_initiate(code) {
        Ok(r) => r,
        Err(e) => e,
    }
}

fn copy_clip(text: &str) -> bool {
    use std::io::Write;
    let mut child = match std::process::Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.wait();
        return false;
    };
    if stdin.write_all(text.as_bytes()).is_err() {
        drop(stdin);
        let _ = child.wait();
        return false;
    }
    drop(stdin);
    matches!(child.wait(), Ok(status) if status.success())
}

fn clip_toast(s: &str) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    let count = line.chars().count();
    let mut out: String = line.chars().take(48).collect();
    if count > 48 {
        out.push('…');
    }
    out
}

fn run_ui(call_only: bool, no_incoming: bool, place: Option<String>) {
    let mut app = App::new(call_only, no_incoming);
    let mut host = Host { dirty: true, quit: false, step_ms: 1000 };
    if let Some(number) = place {
        app.user(&mut host, UserCmd::Dial(number));
    }
    app.sync_views();
    let opts = if call_only {
        WindowOpts { app_id: "n9-callui", title: "Вызов", fullscreen: true, gpu_late: true }
    } else {
        WindowOpts { app_id: "n9-dialer", title: "Телефон", fullscreen: false, gpu_late: false }
    };
    if let Err(e) = n9_dialer::win::run(&opts, &mut host, &mut app) {
        eprintln!("n9-dialer: окно: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::check_place_number;

    #[test]
    fn place_number_accepts_emergency_and_rejects_ussd() {
        assert!(check_place_number("112").is_ok());
        assert!(check_place_number("0555010203").is_ok());
        assert!(check_place_number("+996555010203").is_ok());
        assert!(check_place_number("*100#").is_err());
        assert!(check_place_number("1").is_err());
        assert!(check_place_number("абв").is_err());
        assert!(check_place_number("").is_err());
    }
}
