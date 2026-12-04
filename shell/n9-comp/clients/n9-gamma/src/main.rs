//! Sets a night ramp on `zwlr_gamma_control_manager_v1` and stays up.
//!
//! Red and green are linear `0..65535`, blue is all zeros. The ramp is not
//! removed on the way out: the process lives until it is killed so the
//! compositor can paint a frame with the ramp still installed.
//!
//! `argv[1]` is the report file. On success it contains `gamma-set size=N`.

use std::env;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::process::ExitCode;

use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols_wlr::gamma_control::v1::client::{
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

struct App {
    manager: Option<ZwlrGammaControlManagerV1>,
    output: Option<wl_output::WlOutput>,
    control: Option<ZwlrGammaControlV1>,
    size: Option<u32>,
    failed: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-gamma: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let report = env::args().nth(1).ok_or("usage: n9-gamma <report-file>")?;

    let conn = Connection::connect_to_env().map_err(|err| format!("connect: {err}"))?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());

    let mut app = App {
        manager: None,
        output: None,
        control: None,
        size: None,
        failed: false,
    };
    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("registry: {err}"))?;
    if app.failed {
        return Err("gamma control failed".into());
    }
    let manager = app
        .manager
        .take()
        .ok_or("missing zwlr_gamma_control_manager_v1")?;
    let output = app.output.take().ok_or("no wl_output")?;
    app.control = Some(manager.get_gamma_control(&output, &qh, ()));
    // Keep the manager alive so the global binding is not dropped early.
    app.manager = Some(manager);
    app.output = Some(output);

    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("gamma_size: {err}"))?;
    if app.failed {
        return Err("gamma control failed".into());
    }
    let size = app.size.ok_or("compositor sent no gamma_size")?;
    let fd = ramp_fd(size)?;
    app.control
        .as_ref()
        .ok_or("no gamma control")?
        .set_gamma(fd.as_fd());
    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("set_gamma: {err}"))?;
    if app.failed {
        return Err("set_gamma rejected".into());
    }

    std::fs::write(&report, format!("gamma-set size={size}\n"))
        .map_err(|err| format!("report: {err}"))?;

    // Block until the compositor hangs up or the process is killed.
    // Do not send zwlr_gamma_control_v1.destroy.
    loop {
        queue
            .blocking_dispatch(&mut app)
            .map_err(|err| format!("wayland: {err}"))?;
        if app.failed {
            return Err("gamma control failed while waiting".into());
        }
    }
}

/// R, then G, then B. Each ramp is `size` native-endian `u16`s.
fn ramp_fd(size: u32) -> Result<OwnedFd, String> {
    let n = size as usize;
    if n == 0 || n > 8192 {
        return Err(format!("gamma size {size}"));
    }
    let denom = (n - 1).max(1) as u64;
    let mut samples = Vec::with_capacity(n * 3);
    for i in 0..n {
        samples.push(((i as u64) * 65535 / denom) as u16);
    }
    for i in 0..n {
        samples.push(((i as u64) * 65535 / denom) as u16);
    }
    samples.extend(std::iter::repeat(0u16).take(n));

    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_ne_bytes());
    }

    let name = std::ffi::CString::new("n9-gamma").map_err(|err| err.to_string())?;
    let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return Err(format!("memfd: {}", std::io::Error::last_os_error()));
    }
    let mut file = unsafe { File::from_raw_fd(raw) };
    file.write_all(&bytes).map_err(|err| err.to_string())?;
    file.seek(SeekFrom::Start(0))
        .map_err(|err| err.to_string())?;
    Ok(OwnedFd::from(file))
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version: _,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "zwlr_gamma_control_manager_v1" if state.manager.is_none() => {
                state.manager = Some(registry.bind(name, 1, qh, ()));
            }
            "wl_output" if state.output.is_none() => {
                state.output = Some(registry.bind(name, 1, qh, ()));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, ()> for App {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => state.size = Some(size),
            zwlr_gamma_control_v1::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(App: ignore wl_output::WlOutput);
delegate_noop!(App: ZwlrGammaControlManagerV1);
