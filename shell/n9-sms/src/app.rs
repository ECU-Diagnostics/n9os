//! Окно Wayland. Рисуем только когда есть изменение, в простое блокируемся в poll.
//! Ввод: zwp_text_input_v3 (клавиатура n9-keyboard) и wl_keyboard как запасной путь на ПК.
use std::collections::HashSet;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::Instant;

use n9_sms::daemon::import_existing;
use n9_gfx::present::{buffer_px, GpuWin};
use n9_gfx::{Canvas, Gfx};
use n9_sms::input::{self, EditCmd, Focus};
use n9_sms::mm::{AnyModem, Ingestor, Messaging};
use n9_sms::pen::Pen;
use n9_sms::phone;
use n9_sms::store::Store;
use n9_sms::theme;
use n9_sms::timefmt;
use n9_sms::ui_list::{ListHit, ListUi};
use n9_sms::ui_thread::{ThreadHit, ThreadUi};
use n9_sms::ui_ussd::{UssdHit, UssdUi};
use n9_sms::ussd::{Session, UssdState, UssdTransport};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler, BTN_RIGHT};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowDecorations, WindowHandler};
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_callback, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as fsm, wp_fractional_scale_v1 as fs};
use wayland_protocols::wp::text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

pub struct Launch {
    pub db: PathBuf,
    pub mock: bool,
    pub take_from_modem: bool,
    pub open_peer: Option<String>,
    pub new_conv: bool,
}

struct Press {
    x0: f32,
    y0: f32,
    last_y: f32,
    scrolling: bool,
    at: Instant,
    held: bool,
}

enum View {
    List(ListUi),
    Thread(ThreadUi),
    Ussd(UssdUi),
}

/// Запрос USSD не уходит, пока пользователь не нажмёт «Запросить».
enum UssdLink {
    Live(Session<n9_sms::ussd::MmUssd>),
    Mock(Session<n9_sms::ussd::ScriptedUssd>),
    Off(Session<OfflineUssd>),
}

struct OfflineUssd;

impl UssdTransport for OfflineUssd {
    fn initiate(&mut self, _: &str) -> Result<String, String> {
        Err("модем недоступен".into())
    }
    fn respond(&mut self, _: &str) -> Result<String, String> {
        Err("модем недоступен".into())
    }
    fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn state(&mut self) -> Result<UssdState, String> {
        Ok(UssdState::Idle)
    }
}

struct App {
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    shm: Shm,
    qh: QueueHandle<App>,
    window: Window,
    viewport: Option<wp_viewport::WpViewport>,
    pool: SlotPool,
    swap_rb: bool,
    scale: f64,
    int_scale: i32,
    lw: u32,
    lh: u32,
    configured: bool,
    dirty: bool,
    frame_pending: bool,
    gfx: Gfx,
    gpu: Option<GpuWin>,
    view: View,
    store: Store,
    modem: AnyModem,
    ingestor: Ingestor,
    take: bool,
    deleted: HashSet<String>,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    ti_mgr: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    text_input: Option<zwp_text_input_v3::ZwpTextInputV3>,
    seat_obj: Option<wl_seat::WlSeat>,
    shift: bool,
    ctrl: bool,
    press: Option<Press>,
    cause_other: bool,
    modem_note: String,
    /// USSD подключается в `show_ussd`, не при старте процесса.
    ussd: UssdLink,
    ussd_ed: input::Editor,
    mock_modem: bool,
}

pub fn run(launch: Launch) -> Result<(), String> {
    let mut store = Store::open_path(&launch.db).map_err(|e| e.to_string())?;
    store.load_contact_names();
    if launch.mock && store.conversations().map(|c| c.is_empty()).unwrap_or(true) {
        store.seed_demo().map_err(|e| e.to_string())?;
    }
    let mut modem = AnyModem::open(launch.mock);
    let modem_note = if launch.mock {
        String::new()
    } else if modem.is_offline() {
        "модем недоступен".into()
    } else {
        String::new()
    };
    if let Err(e) = import_existing(&mut store, modem.as_messaging(), launch.take_from_modem) {
        eprintln!("n9-sms: импорт: {e}");
    }

    let conn = Connection::connect_to_env().map_err(|e| format!("нет Wayland: {e}"))?;
    let (globals, mut eq) = registry_queue_init::<App>(&conn).map_err(|e| format!("реестр: {e}"))?;
    let qh = eq.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let xdg = XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fsmgr: Option<fsm::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let ti_mgr: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3> = globals.bind(&qh, 1..=1, ()).ok();

    let surface = compositor.create_surface(&qh);
    let viewport = match (&viewporter, &fsmgr) {
        (Some(v), Some(m)) => {
            m.get_fractional_scale(&surface, &qh, ());
            Some(v.get_viewport(&surface, &qh, ()))
        }
        _ => None,
    };
    let window = xdg.create_window(surface, WindowDecorations::None, &qh);
    window.set_title("Сообщения");
    window.set_app_id("n9-sms");
    window.set_maximized();
    window.commit();

    let swap_rb = !shm.formats().contains(&wl_shm::Format::Abgr8888);
    let env_scale = std::env::var("N9_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.75);
    let pool = SlotPool::new(4096, &shm).map_err(|e| format!("shm: {e}"))?;
    let mut gfx = Gfx::new().map_err(|e| format!("шрифты n9-gfx: {e}"))?;
    let gpu = if n9_gfx::present::gpu_wanted() {
        let dpy = conn.backend().display_ptr() as *mut std::ffi::c_void;
        match GpuWin::new(dpy, &mut gfx) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("n9-sms: shm-fallback (GPU недоступен: {e})");
                None
            }
        }
    } else {
        eprintln!("n9-sms: cpu (N9_GPU=0)");
        None
    };
    let view = initial_view(&mut store, &launch);

    let mut app = App {
        registry: RegistryState::new(&globals),
        seat: SeatState::new(&globals, &qh),
        output: OutputState::new(&globals, &qh),
        shm,
        qh,
        window,
        viewport,
        pool,
        swap_rb,
        scale: env_scale,
        int_scale: 1,
        lw: 393,
        lh: 816,
        configured: false,
        dirty: true,
        frame_pending: false,
        gfx,
        gpu,
        view,
        store,
        modem,
        ingestor: Ingestor::default(),
        take: launch.take_from_modem,
        deleted: HashSet::new(),
        touch: None,
        pointer: None,
        keyboard: None,
        ti_mgr,
        text_input: None,
        seat_obj: None,
        shift: false,
        ctrl: false,
        press: None,
        cause_other: true,
        modem_note,
        ussd: UssdLink::Off(Session::new(OfflineUssd)),
        ussd_ed: input::Editor::new(),
        mock_modem: launch.mock,
    };

    loop {
        app.fire_list_hold();
        app.drain_modem();
        if app.configured && app.dirty && !app.frame_pending {
            app.draw();
        }
        let _ = eq.flush();
        if eq.dispatch_pending(&mut app).is_err() {
            break;
        }
        let mut modem_ready = false;
        if let Some(guard) = eq.prepare_read() {
            let wl_fd = guard.connection_fd().as_raw_fd();
            let wake = app.modem.wake_fd().unwrap_or(-1);
            let mut fds = [
                libc::pollfd { fd: wl_fd, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: wake, events: libc::POLLIN, revents: 0 },
            ];
            let nfds = if wake >= 0 { 2 } else { 1 };
            let timeout = if app.dirty { 0 } else { app.hold_wait_ms() };
            let r = unsafe { libc::poll(fds.as_mut_ptr(), nfds, timeout) };
            if r < 0 {
                let err = std::io::Error::last_os_error();
                drop(guard);
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            let wl_ready = fds[0].revents != 0;
            modem_ready = nfds == 2 && fds[1].revents != 0;
            if wl_ready {
                if guard.read().is_err() {
                    break;
                }
            } else {
                drop(guard);
            }
        }
        if modem_ready {
            app.dirty = true;
        }
        if eq.dispatch_pending(&mut app).is_err() {
            break;
        }
    }
    Ok(())
}

fn initial_view(store: &mut Store, launch: &Launch) -> View {
    let now = timefmt::now_ms();
    if launch.new_conv && launch.open_peer.is_none() {
        return View::Thread(ThreadUi::new_conversation());
    }
    if let Some(peer) = &launch.open_peer {
        let peer = phone::normalize(peer);
        let _ = store.mark_read(&peer);
        let msgs = store.messages(&peer).unwrap_or_default();
        let title = store.display_name(&peer);
        return View::Thread(ThreadUi::from_messages(&peer, &title, &msgs, now));
    }
    let convs = store.conversations().unwrap_or_default();
    View::List(ListUi::new(&convs, now))
}

impl App {
    fn eff_scale(&self) -> f64 {
        if self.viewport.is_some() {
            self.scale
        } else {
            self.int_scale.max(1) as f64
        }
    }

    fn buf_size(&self) -> (i32, i32) {
        let (w, h) = buffer_px(self.lw as f64, self.lh as f64, self.eff_scale(), output_px(&self.output));
        (w as i32, h as i32)
    }

    fn to_phys(&self, x: f32, y: f32) -> (f32, f32) {
        let s = self.eff_scale() as f32;
        (x * s, y * s)
    }

    fn draw(&mut self) {
        self.mark_blocked_rows();
        let (pw, ph) = self.buf_size();
        if pw <= 0 || ph <= 0 {
            return;
        }
        let (pw, ph) = (pw as u32, ph as u32);
        let surf = self.window.wl_surface().clone();
        let (lw, lh) = (self.lw as i32, self.lh as i32);
        let viewport = self.viewport.clone();
        let int_scale = self.int_scale.max(1);
        let qh = self.qh.clone();
        let set_scale = |surf: &wl_surface::WlSurface| {
            if let Some(vp) = &viewport {
                surf.set_buffer_scale(1);
                vp.set_destination(lw, lh);
            } else {
                surf.set_buffer_scale(int_scale);
            }
        };
        // Рисуем в физических пикселях: холст масштаба 1.0 (раскладка в ui_* считает в px).
        if let Some(gpu) = self.gpu.as_mut() {
            let sp = wayland_client::Proxy::id(&surf).as_ptr() as *mut std::ffi::c_void;
            let (view, note) = (&mut self.view, self.modem_note.as_str());
            let r = gpu.render(sp, pw, ph, 1.0, &mut self.gfx, |c| paint(c, view, note), || {
                set_scale(&surf);
                surf.frame(&qh, ());
            });
            match r {
                Ok(()) => {
                    self.frame_pending = true;
                    self.dirty = false;
                    self.sync_text_input();
                    return;
                }
                Err(e) => {
                    eprintln!("n9-sms: GPU-кадр не удался ({e}); переходим на wl_shm");
                    self.gpu = None;
                }
            }
        }
        let stride = pw as i32 * 4;
        let need = (stride as usize) * ph as usize;
        if self.pool.len() < need && self.pool.resize(need * 2).is_err() {
            return;
        }
        let format = if self.swap_rb { wl_shm::Format::Argb8888 } else { wl_shm::Format::Abgr8888 };
        let Ok((buffer, canvas)) = self.pool.create_buffer(pw as i32, ph as i32, stride, format) else { return };
        {
            let mut c = Canvas::new(canvas, pw, ph, 1.0, &mut self.gfx);
            paint(&mut c, &mut self.view, &self.modem_note);
        }
        if self.swap_rb {
            for px in canvas.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        set_scale(&surf);
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        surf.frame(&self.qh, ());
        self.frame_pending = true;
        let _ = buffer.attach_to(&surf);
        self.window.commit();
        self.dirty = false;
        self.sync_text_input();
    }

    fn sync_text_input(&mut self) {
        let Some(ti) = self.text_input.clone() else { return };
        let (bw, bh) = self.buf_size();
        let ussd_sur = self.ussd_ed.surrounding();
        let opts = match &self.view {
            View::Thread(t) => {
                let phone = t.is_new() && t.focus() == Focus::Number;
                input::TiOpts {
                    enable: true,
                    phone,
                    rect: t.cursor_rect_logical(bw as f32, bh as f32, self.lw as f32, self.lh as f32),
                    surrounding: t.surrounding_focused(),
                    cause_other: self.cause_other,
                }
            }
            View::Ussd(_) => input::TiOpts {
                enable: true,
                phone: true,
                rect: ussd_field_logical(bw as f32, bh as f32, self.lw as f32, self.lh as f32),
                surrounding: ussd_sur,
                cause_other: self.cause_other,
            },
            View::List(_) => input::TiOpts {
                enable: false,
                phone: false,
                rect: (0, 0, 0, 0),
                surrounding: (String::new(), 0, 0),
                cause_other: true,
            },
        };
        input::ti_configure(&ti, &opts);
        self.cause_other = false;
    }

    fn bind_text_input(&mut self, qh: &QueueHandle<Self>) {
        if self.text_input.is_some() {
            return;
        }
        let (Some(mgr), Some(seat)) = (&self.ti_mgr, &self.seat_obj) else { return };
        self.text_input = Some(mgr.get_text_input(seat, qh, ()));
        self.cause_other = true;
        self.dirty = true;
    }

    fn drain_modem(&mut self) {
        self.modem.clear_wake();
        let batch = match self.modem.poll(0) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("n9-sms: модем: {e}");
                return;
            }
        };
        // Та же логика, что у демона: с модема удаляем только то, что уже в базе.
        let changed = !batch.is_empty();
        for sms in batch {
            let Some(msg) =
                n9_sms::daemon::accept(&mut self.store, &mut self.modem, &mut self.ingestor, &mut self.deleted, sms, self.take)
            else {
                continue;
            };
            if !msg.outgoing && n9_sms::block::is_blocked(&msg.peer) {
                if let Err(e) = self.store.mark_read(&msg.peer) {
                    eprintln!("n9-sms: прочитано: {e}");
                }
            }
        }
        if changed {
            self.refresh_view();
        }
    }

    fn refresh_view(&mut self) {
        let now = timefmt::now_ms();
        match &mut self.view {
            View::List(list) => {
                let scroll = list.scroll();
                let convs = self.store.conversations().unwrap_or_default();
                *list = ListUi::new(&convs, now);
                list.set_scroll(scroll);
            }
            View::Thread(t) => {
                if !t.is_new() {
                    let peer = t.peer().to_string();
                    let scroll = t.scroll();
                    let msgs = self.store.messages(&peer).unwrap_or_default();
                    t.replace_messages(&msgs, now);
                    t.set_scroll(scroll);
                }
            }
            View::Ussd(_) => {}
        }
        self.dirty = true;
    }

    fn open_peer(&mut self, raw: &str) {
        let peer = phone::normalize(raw);
        if peer.is_empty() {
            return;
        }
        let _ = self.store.mark_read(&peer);
        let msgs = self.store.messages(&peer).unwrap_or_default();
        let title = self.store.display_name(&peer);
        self.view = View::Thread(ThreadUi::from_messages(&peer, &title, &msgs, timefmt::now_ms()));
        self.cause_other = true;
        self.dirty = true;
    }

    fn show_list(&mut self) {
        let convs = self.store.conversations().unwrap_or_default();
        self.view = View::List(ListUi::new(&convs, timefmt::now_ms()));
        self.cause_other = true;
        self.dirty = true;
    }

    fn show_new(&mut self) {
        self.view = View::Thread(ThreadUi::new_conversation());
        self.cause_other = true;
        self.dirty = true;
    }

    fn send(&mut self) {
        let (peer, body) = {
            let View::Thread(t) = &self.view else { return };
            if !t.can_send() {
                return;
            }
            let peer = if t.is_new() { phone::normalize(t.number_text()) } else { t.peer().to_string() };
            let body = t.draft_text().trim().to_string();
            (peer, body)
        };
        if !phone::is_dialable(&peer) || body.is_empty() {
            return;
        }
        let ts = timefmt::now_ms();
        let Ok(msg) = self.store.insert(&peer, &body, ts, true, true, None, "pending") else { return };
        match self.modem.send_text(&peer, &body) {
            Ok(sms) => {
                let _ = self.store.set_status(msg.id, "sent");
                if let Err(e) = self.store.note_submit_ref(msg.id, &sms.path, sms.message_reference) {
                    eprintln!("n9-sms: ссылка доставки: {e}");
                }
            }
            Err(e) => {
                eprintln!("n9-sms: отправка: {e}");
                let _ = self.store.set_status(msg.id, "failed");
            }
        }
        self.open_peer(&peer);
    }

    fn show_ussd(&mut self) {
        let (link, err) = if self.mock_modem {
            let mut scripted = n9_sms::ussd::ScriptedUssd::new(vec![("*100#".into(), "Баланс: 50 с".into())]);
            scripted.follow = UssdState::UserResponse;
            (UssdLink::Mock(Session::new(scripted)), String::new())
        } else {
            match n9_sms::ussd::MmUssd::connect() {
                Ok(m) => (UssdLink::Live(Session::new(m)), String::new()),
                Err(e) => (UssdLink::Off(Session::new(OfflineUssd)), e),
            }
        };
        self.ussd = link;
        let mut ui = UssdUi::new();
        if !err.is_empty() {
            ui.set_reply("", false, &err);
        }
        self.view = View::Ussd(ui);
        self.ussd_ed = input::Editor::new();
        self.cause_other = true;
        self.dirty = true;
    }

    fn ussd_send(&mut self) {
        let (cmd, prev) = match &self.view {
            View::Ussd(ui) => (ui.command.clone(), ui.reply.clone()),
            _ => return,
        };
        let result = match &mut self.ussd {
            UssdLink::Live(s) => s.send(&cmd),
            UssdLink::Mock(s) => s.send(&cmd),
            UssdLink::Off(s) => s.send(&cmd),
        };
        let follow = self.ussd_needs_reply();
        match result {
            Ok(reply) => self.apply_ussd(reply, String::new(), follow, follow),
            Err(e) => self.apply_ussd(prev, e, follow, false),
        }
    }

    fn ussd_cancel(&mut self) {
        let res = match &mut self.ussd {
            UssdLink::Live(s) => s.cancel(),
            UssdLink::Mock(s) => s.cancel(),
            UssdLink::Off(s) => s.cancel(),
        };
        match res {
            Ok(()) => self.apply_ussd(String::new(), String::new(), false, true),
            Err(e) => {
                let follow = self.ussd_needs_reply();
                let prev = match &self.view {
                    View::Ussd(ui) => ui.reply.clone(),
                    _ => String::new(),
                };
                self.apply_ussd(prev, e, follow, false);
            }
        }
    }

    fn ussd_needs_reply(&self) -> bool {
        match &self.ussd {
            UssdLink::Live(s) => s.state.needs_reply(),
            UssdLink::Mock(s) => s.state.needs_reply(),
            UssdLink::Off(s) => s.state.needs_reply(),
        }
    }

    fn apply_ussd(&mut self, reply: String, err: String, follow: bool, clear_cmd: bool) {
        if let View::Ussd(ui) = &mut self.view {
            ui.set_reply(&reply, follow, &err);
            if clear_cmd {
                ui.set_command(String::new());
            }
        }
        if clear_cmd {
            self.ussd_ed = input::Editor::new();
        }
        self.cause_other = true;
        self.dirty = true;
    }

    fn on_tap(&mut self, x: f32, y: f32) {
        let (x, y) = self.to_phys(x, y);
        let (bw, bh) = self.buf_size();
        let act = match &self.view {
            View::List(list) => match list.hit(x, y) {
                Some(ListHit::Open(peer)) => Tap::Open(peer.clone()),
                Some(ListHit::Compose) => Tap::Compose,
                Some(ListHit::Ussd) => Tap::Ussd,
                None => Tap::None,
            },
            View::Thread(t) => match t.hit(x, y) {
                Some(ThreadHit::Back) => Tap::Back,
                Some(ThreadHit::Send) => Tap::Send,
                Some(ThreadHit::FocusDraft) => Tap::FocusDraft,
                Some(ThreadHit::FocusNumber) => Tap::FocusNumber,
                Some(ThreadHit::Attach) => Tap::Attach,
                None => Tap::None,
            },
            View::Ussd(ui) => match ui.hit(x, y, bw as f32, bh as f32) {
                UssdHit::Back => Tap::Back,
                UssdHit::Send => Tap::UssdSend,
                UssdHit::Cancel => Tap::UssdCancel,
                UssdHit::None => Tap::None,
            },
        };
        match act {
            Tap::Open(peer) => self.open_peer(&peer),
            Tap::Compose => self.show_new(),
            Tap::Ussd => self.show_ussd(),
            Tap::Back => self.show_list(),
            Tap::Send => self.send(),
            Tap::UssdSend => self.ussd_send(),
            Tap::UssdCancel => self.ussd_cancel(),
            Tap::FocusDraft => {
                if let View::Thread(t) = &mut self.view {
                    t.set_focus(Focus::Draft);
                }
                self.cause_other = true;
                self.dirty = true;
            }
            Tap::FocusNumber => {
                if let View::Thread(t) = &mut self.view {
                    t.set_focus(Focus::Number);
                }
                self.cause_other = true;
                self.dirty = true;
            }
            Tap::Attach => self.set_note(&n9_sms::mms::unavailable()),
            Tap::None => {}
        }
    }

    fn on_drag(&mut self, y_log: f32) {
        let (_, y) = self.to_phys(0.0, y_log);
        let Some(p) = &mut self.press else { return };
        let dy = y - p.last_y;
        let moved = (y - p.y0).abs() > theme::dp(8.0);
        p.last_y = y;
        let scrolling = p.scrolling || moved;
        p.scrolling = scrolling;
        if !scrolling {
            return;
        }
        match &mut self.view {
            View::List(list) => list.scroll_by(dy),
            View::Thread(t) => t.scroll_by(dy),
            View::Ussd(_) => return,
        }
        self.dirty = true;
    }

    fn mark_blocked_rows(&mut self) {
        if let View::List(list) = &mut self.view {
            let peers = n9_sms::block::list();
            list.set_blocked(&peers);
        }
    }

    fn set_note(&mut self, text: &str) {
        self.modem_note = text.to_string();
        if let View::Thread(t) = &mut self.view {
            t.set_notice(text);
        }
        self.dirty = true;
    }

    fn hold_wait_ms(&self) -> i32 {
        let Some(p) = &self.press else { return -1 };
        if p.held || p.scrolling || !matches!(self.view, View::List(_)) {
            return -1;
        }
        let left = 500i32.saturating_sub(p.at.elapsed().as_millis() as i32);
        left.max(1)
    }

    fn fire_list_hold(&mut self) {
        let due = self.press.as_ref().is_some_and(|p| {
            !p.held && !p.scrolling && matches!(self.view, View::List(_)) && p.at.elapsed().as_millis() >= 500
        });
        if !due {
            return;
        }
        let (x, y) = {
            let Some(p) = &mut self.press else { return };
            p.held = true;
            (p.x0, p.y0)
        };
        self.on_list_menu(x, y);
    }

    /// ПКМ и долгое нажатие по строке списка: в список или из списка. Номер в stderr не пишем.
    fn on_list_menu(&mut self, x: f32, y: f32) {
        let (x, y) = self.to_phys(x, y);
        let peer = match &mut self.view {
            View::List(list) => list.secondary(x, y),
            _ => None,
        };
        let Some(peer) = peer else { return };
        let res = if n9_sms::block::is_blocked(&peer) {
            n9_sms::block::unblock(&peer)
        } else {
            n9_sms::block::block(&peer)
        };
        match res {
            Ok(()) => {
                self.modem_note.clear();
                self.refresh_view();
            }
            Err(e) => {
                eprintln!("n9-sms: чёрный список: {e}");
                self.set_note("не удалось изменить чёрный список");
            }
        }
    }

    fn type_text(&mut self, s: &str) {
        if matches!(self.view, View::Ussd(_)) {
            self.ussd_ed.insert(s);
            let text = self.ussd_ed.text().to_string();
            if let View::Ussd(ui) = &mut self.view {
                ui.set_command(text);
            }
            self.cause_other = true;
            self.dirty = true;
            return;
        }
        let View::Thread(t) = &mut self.view else { return };
        t.focused_editor().insert(s);
        self.cause_other = true;
        self.dirty = true;
    }

    fn backspace(&mut self) {
        if matches!(self.view, View::Ussd(_)) {
            self.ussd_ed.backspace();
            let text = self.ussd_ed.text().to_string();
            if let View::Ussd(ui) = &mut self.view {
                ui.set_command(text);
            }
            self.cause_other = true;
            self.dirty = true;
            return;
        }
        let View::Thread(t) = &mut self.view else { return };
        t.focused_editor().backspace();
        self.cause_other = true;
        self.dirty = true;
    }
}

enum Tap {
    Open(String),
    Compose,
    Ussd,
    Back,
    Send,
    UssdSend,
    UssdCancel,
    FocusDraft,
    FocusNumber,
    Attach,
    None,
}

fn ussd_field_logical(bw: f32, bh: f32, lw: f32, lh: f32) -> (i32, i32, i32, i32) {
    let pad = theme::dp(16.0);
    let x = pad;
    let y = theme::dp(64.0) + theme::dp(28.0);
    let w = (bw - pad * 2.0).max(1.0);
    let h = theme::dp(52.0);
    let sx = if bw > 1.0 { lw / bw } else { 1.0 };
    let sy = if bh > 1.0 { lh / bh } else { 1.0 };
    (
        (x * sx).round() as i32,
        (y * sy).round() as i32,
        ((w * sx).round() as i32).max(1),
        ((h * sy).round() as i32).max(1),
    )
}

fn paint(c: &mut Canvas, view: &mut View, note: &str) {
    if let View::List(list) = view {
        list.set_banner(note);
    }
    let mut p = Pen::new(c);
    p.clear(theme::BG);
    match view {
        View::List(list) => list.draw(&mut p),
        View::Thread(thread) => thread.draw(&mut p),
        View::Ussd(ui) => ui.draw(&mut p),
    }
}

/// Физический размер текущего режима первого вывода (с учётом поворота).
fn output_px(state: &OutputState) -> Option<(i32, i32)> {
    use wayland_client::protocol::wl_output::Transform as T;
    let o = state.outputs().next()?;
    let i = state.info(&o)?;
    let m = i.modes.iter().find(|m| m.current)?;
    let (w, h) = m.dimensions;
    Some(if matches!(i.transform, T::_90 | T::_270 | T::Flipped90 | T::Flipped270) { (h, w) } else { (w, h) })
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        self.int_scale = f.max(1);
        if self.viewport.is_none() {
            self.dirty = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        if self.dirty {
            self.draw();
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        std::process::exit(0);
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        if let (Some(w), Some(h)) = c.new_size {
            let (w, h) = (w.get(), h.get());
            if w > 0 && h > 0 {
                self.lw = w;
                self.lh = h;
            }
        }
        self.configured = true;
        self.dirty = true;
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.seat_obj = Some(seat);
    }
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        self.seat_obj = Some(seat.clone());
        if cap == Capability::Touch && self.touch.is_none() {
            self.touch = self.seat.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat.get_pointer(qh, &seat).ok();
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seat.get_keyboard(qh, &seat, None).ok();
        }
        self.bind_text_input(qh);
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch {
            if let Some(t) = self.touch.take() {
                t.release();
            }
        }
        if cap == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        let sym = keysym_name(event.keysym);
        let utf8 = event.utf8.unwrap_or_default();
        // Shift+Enter в беседе — перевод строки. edit_cmd этого не знает.
        if (sym == "Return" || sym == "KP_Enter") && self.shift && !matches!(self.view, View::Ussd(_)) {
            self.type_text("\n");
            return;
        }
        match input::edit_cmd(sym, self.ctrl, &utf8) {
            EditCmd::None => {}
            EditCmd::Insert(s) => {
                if !s.chars().all(|c| c.is_control()) {
                    self.type_text(&s);
                }
            }
            EditCmd::Backspace => self.backspace(),
            EditCmd::Submit => {
                if matches!(self.view, View::Ussd(_)) {
                    self.ussd_send();
                } else {
                    self.send();
                }
            }
            EditCmd::Back => {
                if !matches!(self.view, View::List(_)) {
                    self.show_list();
                }
            }
            EditCmd::SelectAll | EditCmd::Copy | EditCmd::Paste | EditCmd::Cut => {
                self.set_note("буфер обмена с клавиатуры не проверен");
            }
        }
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: u32,
    ) {
        self.shift = modifiers.shift;
        self.ctrl = modifiers.ctrl;
    }
}

fn keysym_name(k: Keysym) -> &'static str {
    match k.raw() {
        0xff08 => "BackSpace",
        0xff0d => "Return",
        0xff8d => "KP_Enter",
        0xff1b => "Escape",
        0x0061 | 0x0041 => "a",
        0x0063 | 0x0043 => "c",
        0x0076 | 0x0056 => "v",
        0x0078 | 0x0058 => "x",
        _ => "",
    }
}

impl TouchHandler for App {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: wl_surface::WlSurface,
        id: i32,
        pos: (f64, f64),
    ) {
        if id != 0 && self.press.is_some() {
            return;
        }
        let (x, y) = (pos.0 as f32, pos.1 as f32);
        self.press = Some(Press { x0: x, y0: y, last_y: y, scrolling: false, at: Instant::now(), held: false });
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: i32) {
        let Some(p) = self.press.take() else { return };
        if !p.scrolling && !p.held {
            self.on_tap(p.x0, p.y0);
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: i32, pos: (f64, f64)) {
        self.on_drag(pos.1 as f32);
        let _ = pos.0;
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.press = None;
    }
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Leave { .. } | PointerEventKind::Motion { .. } => {
                    if self.press.is_some() {
                        self.on_drag(y);
                    }
                }
                PointerEventKind::Press { button, .. } => {
                    if button == BTN_RIGHT {
                        self.on_list_menu(x, y);
                    } else {
                        self.press = Some(Press {
                            x0: x,
                            y0: y,
                            last_y: y,
                            scrolling: false,
                            at: Instant::now(),
                            held: false,
                        });
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if button == BTN_RIGHT {
                        continue;
                    }
                    let Some(p) = self.press.take() else { continue };
                    if !p.scrolling && !p.held {
                        self.on_tap(p.x0, p.y0);
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    let dy = -(vertical.absolute as f32) * self.eff_scale() as f32;
                    match &mut self.view {
                        View::List(list) => list.scroll_by(dy),
                        View::Thread(t) => t.scroll_by(dy),
                        View::Ussd(_) => {}
                    }
                    self.dirty = true;
                }
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_viewporter::WpViewporter, ()> for App {
    fn event(_: &mut Self, _: &wp_viewporter::WpViewporter, _: wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_viewport::WpViewport, ()> for App {
    fn event(_: &mut Self, _: &wp_viewport::WpViewport, _: wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fsm::WpFractionalScaleManagerV1, ()> for App {
    fn event(_: &mut Self, _: &fsm::WpFractionalScaleManagerV1, _: fsm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<fs::WpFractionalScaleV1, ()> for App {
    fn event(app: &mut Self, _: &fs::WpFractionalScaleV1, e: fs::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let fs::Event::PreferredScale { scale } = e {
            app.scale = scale as f64 / 120.0;
            app.dirty = true;
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(app: &mut Self, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            app.frame_pending = false;
            if app.dirty {
                app.draw();
            }
        }
    }
}
impl Dispatch<zwp_text_input_manager_v3::ZwpTextInputManagerV3, ()> for App {
    fn event(
        _: &mut Self,
        _: &zwp_text_input_manager_v3::ZwpTextInputManagerV3,
        _: zwp_text_input_manager_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_text_input_v3::ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mapped = input::map_event(&event);
        if matches!(app.view, View::Ussd(_)) {
            if app.ussd_ed.on_mapped(mapped) {
                let text = app.ussd_ed.text().to_string();
                if let View::Ussd(ui) = &mut app.view {
                    ui.set_command(text);
                }
                app.cause_other = false;
                app.dirty = true;
            }
            return;
        }
        if let View::Thread(t) = &mut app.view {
            if t.focused_editor().on_mapped(mapped) {
                app.cause_other = false;
                app.dirty = true;
            }
        }
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_keyboard!(App);
delegate_touch!(App);
delegate_pointer!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);
