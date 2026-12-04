//! One-shot wlr-screencopy v1 client.
//!
//! `n9-capture <file> wlr`
//!
//! Binds the manager at version 1, so the compositor must send exactly one
//! `buffer` event and no `buffer_done` before `copy`. The file is a PNG when
//! the path ends in `.png`. Otherwise it is text `ok W H yinvert=0/1` plus
//! tightly packed RGBA (row 0 is the first row of the shm buffer, not flipped).

use std::env;
use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use wayland_client::backend::WaylandError;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

struct App {
    output: wl_output::WlOutput,
    manager: ZwlrScreencopyManagerV1,
    buffer_events: u32,
    buffer_done: bool,
    format: Option<wl_shm::Format>,
    width: u32,
    height: u32,
    stride: u32,
    y_invert: bool,
    ready: bool,
    failed: bool,
    error: Option<String>,
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let path = args.next();
    let mode = args.next();
    let extra = args.next();
    if matches!(path.as_deref(), Some("-h") | Some("--help")) {
        usage();
        return ExitCode::SUCCESS;
    }
    let (Some(path), Some("wlr"), None) = (path, mode.as_deref(), extra) else {
        usage();
        return ExitCode::from(2);
    };
    match capture(&path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("n9-capture: {err}");
            ExitCode::from(1)
        }
    }
}

fn usage() {
    eprintln!("usage: n9-capture <file.png|file.raw> wlr");
}

fn capture(path: &str) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|err| format!("connect: {err}"))?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn).map_err(|err| format!("registry: {err}"))?;
    let qh = queue.handle();

    let shm: wl_shm::WlShm = globals
        .bind(&qh, 1..=1, ())
        .map_err(|err| format!("wl_shm: {err}"))?;
    let output: wl_output::WlOutput = globals
        .bind(&qh, 1..=4, ())
        .map_err(|err| format!("wl_output: {err}"))?;
    // Version 1: one buffer event, then the client copies. No buffer_done.
    let manager: ZwlrScreencopyManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .map_err(|err| format!("zwlr_screencopy_manager_v1 v1: {err}"))?;

    let mut app = App {
        output,
        manager,
        buffer_events: 0,
        buffer_done: false,
        format: None,
        width: 0,
        height: 0,
        stride: 0,
        y_invert: false,
        ready: false,
        failed: false,
        error: None,
    };

    let output = app.output.clone();
    let frame = app.manager.capture_output(0, &output, &qh, ());
    drive(&mut queue, &mut app, |app| {
        app.buffer_events > 0 || app.failed
    })?;
    if app.failed {
        return Err("screencopy failed before a buffer event".into());
    }
    if app.buffer_events != 1 || app.buffer_done {
        return Err(format!(
            "expected exactly one buffer event before copy, got {} (buffer_done={})",
            app.buffer_events, app.buffer_done
        ));
    }
    let format = app.format.ok_or("buffer event had no format")?;
    let (width, height, stride) = (app.width, app.height, app.stride);
    if width == 0 || height == 0 || stride < width.saturating_mul(4) {
        return Err(format!("bad buffer {width}x{height} stride {stride}"));
    }
    let bytes = stride as usize * height as usize;
    let (fd, mapping) = alloc_shm(bytes)?;
    let pool = shm.create_pool(fd.as_fd(), i32::try_from(bytes).map_err(|_| "shm size")?, &qh, ());
    let buffer = pool.create_buffer(
        0,
        i32::try_from(width).map_err(|_| "width")?,
        i32::try_from(height).map_err(|_| "height")?,
        i32::try_from(stride).map_err(|_| "stride")?,
        format,
        &qh,
        (),
    );
    frame.copy(&buffer);
    drive(&mut queue, &mut app, |app| app.ready || app.failed)?;
    if app.failed || !app.ready {
        return Err("screencopy copy failed".into());
    }

    let rgba = bgra_to_rgba(mapping.bytes(), stride as usize, width as usize, height as usize, format)?;
    if path_is_png(path) {
        write_png(path, width, height, &rgba)?;
    } else {
        write_raw(path, width, height, app.y_invert, &rgba)?;
    }
    let flag = if app.y_invert { 1 } else { 0 };
    eprintln!("n9-capture: wrote {path} {width}x{height} yinvert={flag} buffers={}", app.buffer_events);
    Ok(())
}

fn drive(
    queue: &mut EventQueue<App>,
    app: &mut App,
    until: impl Fn(&App) -> bool,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if let Some(err) = &app.error {
            return Err(err.clone());
        }
        if until(app) {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(8) {
            return Err("timed out waiting for the compositor".into());
        }
        queue.dispatch_pending(app).map_err(|err| format!("dispatch: {err}"))?;
        if until(app) {
            return Ok(());
        }
        queue.flush().map_err(|err| format!("flush: {err}"))?;
        if let Some(guard) = queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, 200) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                drop(guard);
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("poll: {err}"));
            }
            if rc == 0 {
                drop(guard);
                continue;
            }
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => return Err(format!("read: {err}")),
            }
        } else {
            // Events are already queued. dispatch_pending runs on the next turn.
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn alloc_shm(size: usize) -> Result<(OwnedFd, ShmMap), String> {
    if size == 0 || size > i32::MAX as usize {
        return Err("shm size".into());
    }
    let name = std::ffi::CString::new("n9-capture").map_err(|_| "shm name")?;
    let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return Err(format!("memfd: {}", io::Error::last_os_error()));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    if unsafe { libc::ftruncate(fd.as_raw_fd(), size as i64) } != 0 {
        return Err(format!("ftruncate: {}", io::Error::last_os_error()));
    }
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(format!("mmap: {}", io::Error::last_os_error()));
    }
    Ok((fd, ShmMap { ptr, len: size }))
}

struct ShmMap {
    ptr: *mut libc::c_void,
    len: usize,
}

impl ShmMap {
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.cast(), self.len) }
    }
}

impl Drop for ShmMap {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

fn bgra_to_rgba(
    src: &[u8],
    stride: usize,
    width: usize,
    height: usize,
    format: wl_shm::Format,
) -> Result<Vec<u8>, String> {
    let row = width.checked_mul(4).ok_or("width")?;
    if stride < row {
        return Err("stride".into());
    }
    let mut rgba = vec![0u8; row * height];
    let keep_alpha = matches!(format, wl_shm::Format::Argb8888);
    for y in 0..height {
        let start = y * stride;
        if start + row > src.len() {
            return Err("shm mapping is shorter than the buffer".into());
        }
        for x in 0..width {
            let s = start + x * 4;
            let d = y * row + x * 4;
            // Compositor writes little-endian XRGB/ARGB: memory B, G, R, A.
            rgba[d] = src[s + 2];
            rgba[d + 1] = src[s + 1];
            rgba[d + 2] = src[s];
            rgba[d + 3] = if keep_alpha { src[s + 3] } else { 255 };
        }
    }
    Ok(rgba)
}

fn path_is_png(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

fn write_raw(path: &str, width: u32, height: u32, y_invert: bool, rgba: &[u8]) -> Result<(), String> {
    let mut file = File::create(path).map_err(|err| format!("create {path}: {err}"))?;
    let flag = if y_invert { 1 } else { 0 };
    writeln!(file, "ok {width} {height} yinvert={flag}").map_err(|err| err.to_string())?;
    file.write_all(rgba).map_err(|err| err.to_string())
}

fn write_png(path: &str, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err("png pixel count".into());
    }
    let mut raw = Vec::with_capacity((expected) + height as usize);
    let row = width as usize * 4;
    for y in 0..height as usize {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * row..(y + 1) * row]);
    }
    let idat = zlib_store(&raw);
    let mut file = File::create(path).map_err(|err| format!("create {path}: {err}"))?;
    file.write_all(&[137, 80, 78, 71, 13, 10, 26, 10]).map_err(|err| err.to_string())?;
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    write_chunk(&mut file, b"IHDR", &ihdr)?;
    write_chunk(&mut file, b"IDAT", &idat)?;
    write_chunk(&mut file, b"IEND", &[])?;
    Ok(())
}

fn write_chunk(file: &mut File, kind: &[u8; 4], data: &[u8]) -> Result<(), String> {
    let len = u32::try_from(data.len()).map_err(|_| "png chunk".to_string())?;
    file.write_all(&len.to_be_bytes()).map_err(|err| err.to_string())?;
    file.write_all(kind).map_err(|err| err.to_string())?;
    file.write_all(data).map_err(|err| err.to_string())?;
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    file.write_all(&crc32(&crc_data).to_be_bytes()).map_err(|err| err.to_string())
}

fn zlib_store(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut index = 0;
    loop {
        let end = (index + 65535).min(data.len());
        let chunk = &data[index..end];
        let last = end == data.len();
        out.push(if last { 1 } else { 0 });
        let len = chunk.len() as u16;
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend_from_slice(chunk);
        index = end;
        if last {
            break;
        }
    }
    out.extend(adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &byte in data {
        s1 = (s1 + u32::from(byte)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_shm::WlShm,
        _event: wl_shm::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_shm_pool::WlShmPool,
        _event: wl_shm_pool::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_buffer::WlBuffer,
        _event: wl_buffer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_output::WlOutput,
        _event: wl_output::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for App {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrScreencopyManagerV1,
        _event: <ZwlrScreencopyManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for App {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer { format, width, height, stride } => {
                state.buffer_events = state.buffer_events.saturating_add(1);
                if state.buffer_events == 1 {
                    state.format = shm_format(format);
                    state.width = width;
                    state.height = height;
                    state.stride = stride;
                    if state.format.is_none() {
                        state.error = Some(format!("unsupported shm format {format:?}"));
                    }
                }
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                state.y_invert = y_invert_flag(flags);
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.ready = true,
            zwlr_screencopy_frame_v1::Event::Failed => state.failed = true,
            zwlr_screencopy_frame_v1::Event::BufferDone => state.buffer_done = true,
            zwlr_screencopy_frame_v1::Event::LinuxDmabuf { .. } => {
                state.buffer_events = state.buffer_events.saturating_add(1);
            }
            zwlr_screencopy_frame_v1::Event::Damage { .. } => {}
            _ => {}
        }
    }
}

fn shm_format(format: WEnum<wl_shm::Format>) -> Option<wl_shm::Format> {
    match format {
        WEnum::Value(fmt @ (wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888)) => Some(fmt),
        WEnum::Value(_) | WEnum::Unknown(_) => None,
    }
}

fn y_invert_flag(flags: WEnum<zwlr_screencopy_frame_v1::Flags>) -> bool {
    match flags {
        WEnum::Value(bits) => bits.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
        WEnum::Unknown(raw) => raw & 1 != 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{adler32, bgra_to_rgba, crc32, path_is_png};
    use wayland_client::protocol::wl_shm;

    #[test]
    fn xrgb_bytes_become_rgba() {
        let src = [0u8, 0, 255, 1];
        let rgba = bgra_to_rgba(&src, 4, 1, 1, wl_shm::Format::Xrgb8888).unwrap();
        assert_eq!(rgba, [255, 0, 0, 255]);
    }

    #[test]
    fn png_path_and_checksums() {
        assert!(path_is_png("shot.PNG"));
        assert!(!path_is_png("shot.raw"));
        assert_eq!(adler32(b""), 1);
        assert_eq!(crc32(b"IHDR"), 0xa8a1_ae0a);
    }
}
