use std::{
    ffi::OsString,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

use smithay::{
    desktop::PopupManager,
    input::{Seat, SeatState},
    output::Output,
    reexports::{
        calloop::{Interest, LoopHandle, LoopSignal, Mode, PostAction, generic::Generic},
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
        },
    },
    utils::{Clock, Monotonic},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        dmabuf::DmabufState,
        fractional_scale::FractionalScaleManagerState,
        idle_notify::IdleNotifierState,
        input_method::InputMethodManagerState,
        output::OutputManagerState,
        presentation::PresentationState,
        selection::data_device::DataDeviceState,
        session_lock::SessionLockManagerState,
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{XdgShellState, decoration::XdgDecorationState},
        },
        shm::ShmState,
        socket::ListeningSocketSource,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::XdgActivationState,
    },
};

use crate::{backend::BackendData, input, output, protocols, shell};

/// One frame then exit. The due flag lives on [`N9State::screenshot_due`].
#[derive(Debug, Clone)]
pub struct ScreenshotReq {
    pub path: PathBuf,
    pub after_ms: u64,
}

#[derive(Debug, Clone, clap::Parser)]
#[command(name = "n9-comp")]
pub struct Cli {
    /// Nested winit backend.
    #[arg(long, conflicts_with = "headless")]
    pub winit: bool,
    /// Surfaceless backend (GLES, else pixman).
    #[arg(long, conflicts_with = "winit")]
    pub headless: bool,
    /// Write one PNG and exit. Without `--winit`, selects the headless backend.
    #[arg(long)]
    pub screenshot: Option<PathBuf>,
    /// Delay before the screenshot frame.
    #[arg(long, default_value_t = 800)]
    pub after_ms: u64,
    /// Высота headless-выхода, px (по умолчанию 2244, как у панели; env `N9_PANEL_H`).
    #[arg(long)]
    pub panel_height: Option<i32>,
    /// Shell command spawned once the socket is listening.
    #[arg(short = 'c', long = "command")]
    pub command: Option<String>,
}

pub struct N9State {
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, N9State>,
    pub loop_signal: LoopSignal,
    pub clock: Clock<Monotonic>,
    pub socket_name: OsString,
    pub running: Arc<AtomicBool>,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<N9State>,
    pub data_device_state: DataDeviceState,
    pub viewporter_state: ViewporterState,
    pub fractional_scale_state: FractionalScaleManagerState,
    pub presentation_state: PresentationState,
    pub dmabuf_state: DmabufState,
    pub text_input_state: TextInputManagerState,
    pub input_method_state: InputMethodManagerState,
    pub virtual_keyboard_state: VirtualKeyboardManagerState,
    pub session_lock_state: SessionLockManagerState,
    pub idle_notifier_state: IdleNotifierState<N9State>,
    pub xdg_activation_state: XdgActivationState,
    pub xdg_decoration_state: XdgDecorationState,
    pub popups: PopupManager,

    pub seat: Seat<N9State>,
    pub output: Output,

    pub shell: shell::ShellHub,
    pub protocols_extra: protocols::ProtocolExtra,
    pub input_hub: input::InputHub,
    pub backend: BackendData,

    pub needs_redraw: bool,
    pub dpms_on: bool,
    pub last_frame: Option<crate::render::FramePixels>,
    pub startup_command: Option<String>,
    pub command_spawned: bool,
    pub screenshot: Option<ScreenshotReq>,
    pub screenshot_due: bool,
}

impl N9State {
    pub fn new(
        loop_handle: LoopHandle<'static, N9State>,
        loop_signal: LoopSignal,
        display: Display<N9State>,
        cli: Cli,
    ) -> Self {
        let dh = display.handle();
        let clock = Clock::<Monotonic>::new();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let mut seat_state = SeatState::<Self>::new();
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(&dh);
        // rustix ClockId::Monotonic is CLOCK_MONOTONIC (1).
        let presentation_state = PresentationState::new::<Self>(&dh, clock.id() as u32);
        let dmabuf_state = DmabufState::new();
        let text_input_state = TextInputManagerState::new::<Self>(&dh);
        let input_method_state = InputMethodManagerState::new::<Self, _>(&dh, |_| true);
        let virtual_keyboard_state = VirtualKeyboardManagerState::new::<Self, _>(&dh, |_| true);
        let session_lock_state = SessionLockManagerState::new::<Self, _>(&dh, |_| true);
        let idle_notifier_state = IdleNotifierState::new(&dh, loop_handle.clone());
        let xdg_activation_state = XdgActivationState::new::<Self>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        let popups = PopupManager::default();

        let seat = input::init_seat(&mut seat_state, &dh);
        let shell = shell::ShellHub::new();
        let protocols_extra = protocols::ProtocolExtra::new(&dh);
        let input_hub = input::InputHub::new();

        let output = output::create_panel(&dh);
        let _global = output.create_global::<N9State>(&dh);

        let socket_name = init_socket(display, &loop_handle);

        let startup_command = cli.command;
        let screenshot = cli.screenshot.map(|path| ScreenshotReq {
            path,
            after_ms: cli.after_ms,
        });

        Self {
            display_handle: dh,
            loop_handle,
            loop_signal,
            clock,
            socket_name,
            running: Arc::new(AtomicBool::new(true)),
            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            viewporter_state,
            fractional_scale_state,
            presentation_state,
            dmabuf_state,
            text_input_state,
            input_method_state,
            virtual_keyboard_state,
            session_lock_state,
            idle_notifier_state,
            xdg_activation_state,
            xdg_decoration_state,
            popups,
            seat,
            output,
            shell,
            protocols_extra,
            input_hub,
            backend: BackendData::Uninit,
            needs_redraw: true,
            dpms_on: true,
            last_frame: None,
            startup_command,
            command_spawned: false,
            screenshot,
            screenshot_due: false,
        }
    }
}

fn init_socket(display: Display<N9State>, loop_handle: &LoopHandle<'static, N9State>) -> OsString {
    let listening = ListeningSocketSource::new_auto()
        .unwrap_or_else(|err| panic!("wayland listening socket: {err}"));
    let socket_name = listening.socket_name().to_os_string();

    loop_handle
        .insert_source(listening, |client_stream: UnixStream, _, state: &mut N9State| {
            let data = Arc::new(ClientState::default());
            match state.display_handle.insert_client(client_stream, data.clone()) {
                Ok(client) => {
                    if let Ok(cr) = client.get_credentials(&state.display_handle) {
                        data.set_peer(cr.pid);
                    }
                }
                Err(err) => tracing::error!("failed to insert wayland client: {err}"),
            }
        })
        .unwrap_or_else(|err| panic!("wayland socket source: {err:?}"));

    loop_handle
        .insert_source(
            Generic::new(display, Interest::READ, Mode::Level),
            |_, display, state| {
                // Safety: the display source is never dropped while the loop runs.
                unsafe {
                    if let Err(err) = display.get_mut().dispatch_clients(state) {
                        tracing::error!("dispatch_clients: {err}");
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .unwrap_or_else(|err| panic!("wayland display source: {err:?}"));

    socket_name
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// PID из SO_PEERCRED (0 — не узнали). Заполняется сразу после подключения.
    pid: std::sync::atomic::AtomicI32,
    /// Имя процесса (`/proc/<pid>/comm`) — только для журнала.
    comm: std::sync::Mutex<String>,
}

impl ClientState {
    pub fn pid(&self) -> i32 {
        self.pid.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn set_peer(&self, pid: i32) {
        self.pid.store(pid, std::sync::atomic::Ordering::Relaxed);
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        if let Ok(mut c) = self.comm.lock() {
            *c = comm.trim().to_string();
        }
    }
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        // Страховка для заморозки фона (n9-appd): видно, кого и почему отключили, и был ли он «тихим».
        let pid = self.pid();
        let comm = self.comm.lock().map(|c| c.clone()).unwrap_or_default();
        let quiet = pid > 0 && crate::quiet::is_pid_quiet(pid);
        match &reason {
            DisconnectReason::ConnectionClosed => {
                tracing::info!(pid, %comm, quiet, ?client_id, "клиент отключился");
            }
            DisconnectReason::ProtocolError(err) => {
                tracing::warn!(pid, %comm, quiet, ?client_id, ?err, "клиент отключён композитором (ошибка протокола/переполнение)");
            }
        }
    }
}

smithay::delegate_dispatch2!(N9State);
