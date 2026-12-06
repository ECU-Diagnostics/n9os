mod backend;
mod comp_bus;
mod decor;
mod handlers;
mod input;
mod output;
mod prelaunch;
mod protocols;
mod quiet;
mod render;
mod shell;
mod state;
mod stats;

use std::{
    io::{self, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::atomic::Ordering,
    time::Duration,
};

use clap::Parser;
use smithay::reexports::{
    calloop::{
        EventLoop, Interest, LoopHandle, Mode, PostAction,
        generic::Generic,
        timer::{TimeoutAction, Timer},
    },
    wayland_server::Display,
};

use crate::state::{Cli, N9State};

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let mut cli = Cli::parse();
    // COMMON.md offscreen contract. Same path as `--screenshot`.
    if cli.screenshot.is_none() {
        if let Some(path) = std::env::var_os("N9_DUMP") {
            cli.screenshot = Some(std::path::PathBuf::from(path));
        }
    }
    let height = cli
        .panel_height
        .or_else(|| std::env::var("N9_PANEL_H").ok().and_then(|raw| output::parse_panel_height(&raw)));
    if let Some(height) = height {
        if !output::set_panel_height(height) {
            tracing::warn!(height, "panel height outside 480..=8192, ignored");
        }
    }
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        // rustc ≥ 1.87: set_var is unsafe.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", "/tmp") };
    }

    let mut event_loop: EventLoop<N9State> = EventLoop::try_new()?;
    let display: Display<N9State> = Display::new()?;
    let mut state = N9State::new(event_loop.handle(), event_loop.get_signal(), display, cli.clone());

    if cli.winit {
        let data = backend::winit::init(&mut state)?;
        state.backend = backend::BackendData::Winit(data);
    } else if cli.headless || cli.screenshot.is_some() {
        let data = backend::headless::init(&mut state)?;
        state.backend = backend::BackendData::Headless(data);
    } else {
        let data = backend::drm::init(&mut state)?;
        state.backend = backend::BackendData::Drm(data);
    }

    if let Err(err) = install_signalfd(&state.loop_handle) {
        tracing::warn!("SIGINT/SIGTERM signalfd not installed: {err}");
    }

    println!("WAYLAND_DISPLAY={}", state.socket_name.to_string_lossy());
    let _ = io::stdout().flush();
    unsafe { std::env::set_var("WAYLAND_DISPLAY", &state.socket_name) };
    tracing::info!(socket = %state.socket_name.to_string_lossy(), "listening");

    // `EventLoop::run` blocks in its first poll, so the idle callback cannot spawn `-c`
    // before that poll returns. The screenshot timer used to be the only wake-up, and it
    // fired in the same turn as the spawn, so the client was reset before accept.
    // Spawn first, then arm the timer, so the accept queue is pending when we poll
    // and `--after-ms` is measured from the client's start.
    // На стенде (headless) чужую сессионную шину не занимаем без явной просьбы.
    if !(cli.headless || cli.screenshot.is_some()) || std::env::var_os("N9_COMP_BUS").is_some() {
        comp_bus::install(&state.loop_handle);
    }
    spawn_startup_command(&mut state);
    arm_screenshot_timer(&state);
    if let Ok(script) = std::env::var("N9_TOUCH_SCRIPT") {
        let after = std::env::var("N9_TOUCH_SCRIPT_AFTER_MS")
            .ok()
            .and_then(|raw| raw.parse().ok())
            .unwrap_or(1500);
        input::script::install(&state.loop_handle, &script, after);
    }

    event_loop.run(None, &mut state, |state| {
        let _ = state.display_handle.flush_clients();
        state.output.cleanup();
        // Ингибитор простоя по видимости окна: смена стека, замок и сворачивание будят цикл.
        protocols::idle_sync(state);
        if state.screenshot_due {
            state.needs_redraw = true;
        }
        if state.needs_redraw {
            backend::redraw(state);
        }
        if state.screenshot_due {
            match (state.screenshot.as_ref(), state.last_frame.as_ref()) {
                (Some(req), Some(frame)) => {
                    if let Err(err) = render::write_png(frame, &req.path) {
                        tracing::error!(path = %req.path.display(), "screenshot: {err}");
                    }
                }
                (Some(req), None) => {
                    tracing::error!(path = %req.path.display(), "screenshot requested but no frame was captured");
                }
                _ => {}
            }
            state.running.store(false, Ordering::SeqCst);
            state.loop_signal.stop();
        }
    })?;

    Ok(())
}

fn spawn_startup_command(state: &mut N9State) {
    let Some(cmd) = state.startup_command.clone() else {
        return;
    };
    state.command_spawned = true;
    if let Err(err) = std::process::Command::new("sh")
        .arg("-c")
        .arg(&cmd)
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .spawn()
    {
        tracing::error!("failed to spawn command: {err}");
    }
}

fn arm_screenshot_timer(state: &N9State) {
    let Some(req) = state.screenshot.clone() else {
        return;
    };
    let delay = Duration::from_millis(req.after_ms);
    state
        .loop_handle
        .insert_source(Timer::from_duration(delay), |_, _, state| {
            state.screenshot_due = true;
            state.needs_redraw = true;
            TimeoutAction::Drop
        })
        .unwrap_or_else(|err| panic!("screenshot timer: {err:?}"));
}

/// calloop's `signals` feature is not enabled on smithay's calloop dependency.
fn install_signalfd(handle: &LoopHandle<'static, N9State>) -> Result<(), String> {
    // Safety: the signalfd is owned by the calloop source. SIGINT and SIGTERM are blocked
    // on this thread so the fd, not the default terminate action, observes them.
    let fd = unsafe {
        let mut mask = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        if libc::sigemptyset(mask.as_mut_ptr()) != 0 {
            return Err("sigemptyset".into());
        }
        let mut mask = mask.assume_init();
        if libc::sigaddset(&mut mask, libc::SIGINT) != 0 || libc::sigaddset(&mut mask, libc::SIGTERM) != 0 {
            return Err("sigaddset".into());
        }
        if libc::pthread_sigmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) != 0 {
            return Err("pthread_sigmask".into());
        }
        let fd = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        if fd < 0 {
            return Err("signalfd".into());
        }
        OwnedFd::from_raw_fd(fd)
    };

    handle
        .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            |_, fd, state| {
                let mut buf = [0u8; 128];
                loop {
                    let n = unsafe {
                        libc::read(fd.get_mut().as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                    };
                    if n < 128 {
                        break;
                    }
                }
                state.running.store(false, Ordering::SeqCst);
                state.loop_signal.stop();
                Ok(PostAction::Continue)
            },
        )
        .map_err(|err| format!("{err:?}"))?;
    Ok(())
}
