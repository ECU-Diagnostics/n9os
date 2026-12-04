//! wlr-gamma-control-unstable-v1.
//!
//! Ramps live in this module. [`N9State`] cannot grow a field for them.
//! `None` is identity. DRM `GAMMA_LUT` is applied by L1 from [`ramps`].

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};
use smithay::reexports::wayland_server::{
    backend::ClientId, Client, DataInit, DisplayHandle, New, Resource,
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::N9State;

const MANAGER_VERSION: u32 = 1;
/// Reject a ramp larger than this. The panel path advertises 256.
const MAX_RAMP_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Default)]
struct GammaGlobal;

#[derive(Debug, Default)]
struct GammaData;

struct GammaStore {
    control: Option<ZwlrGammaControlV1>,
    /// Length `3 * gamma_size()`: red, then green, then blue.
    ramp: Option<Vec<u16>>,
}

static GAMMA: Mutex<GammaStore> = Mutex::new(GammaStore {
    control: None,
    ramp: None,
});

static GLOBAL_UP: AtomicBool = AtomicBool::new(false);

fn lock() -> std::sync::MutexGuard<'static, GammaStore> {
    GAMMA.lock().unwrap_or_else(|err| err.into_inner())
}

/// Advertise `zwlr_gamma_control_manager_v1` v1. Idempotent.
///
/// `protocols/mod.rs` must call this from `ProtocolExtra::new` (`gamma::init(dh)`).
pub fn init(dh: &DisplayHandle) {
    if GLOBAL_UP.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = dh.create_global::<N9State, ZwlrGammaControlManagerV1, GammaGlobal>(
        MANAGER_VERSION,
        GammaGlobal,
    );
}

/// Samples per channel. Headless (and until L1 reads `GAMMA_LUT_SIZE`) is 256.
pub fn gamma_size() -> u32 {
    256
}

/// `None` is identity. `Some` has length `3 * gamma_size()`: R, then G, then B.
#[allow(dead_code)] // потребитель появится с GAMMA_LUT на DRM (L1)
pub fn ramps() -> Option<Vec<u16>> {
    lock().ramp.clone()
}

/// Middle sample of each curve (`index = size / 2`). `None` means no ramp (gain 1.0).
pub fn night_lut() -> Option<[u16; 3]> {
    let store = lock();
    let ramp = store.ramp.as_deref()?;
    middle_sample(ramp, gamma_size())
}

fn middle_sample(ramp: &[u16], size: u32) -> Option<[u16; 3]> {
    let size = size as usize;
    if size == 0 || ramp.len() != size.saturating_mul(3) {
        return None;
    }
    let mid = size / 2;
    Some([ramp[mid], ramp[size + mid], ramp[size * 2 + mid]])
}

impl GlobalDispatch2<ZwlrGammaControlManagerV1, N9State> for GammaGlobal {
    fn bind(
        &self,
        _state: &mut N9State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        data_init.init(resource, GammaGlobal);
    }
}

impl Dispatch2<ZwlrGammaControlManagerV1, N9State> for GammaGlobal {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        _manager: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } => {
                let control = data_init.init(id, GammaData);
                if !state.output.owns(&output) {
                    control.failed();
                    return;
                }
                let mut store = lock();
                if store
                    .control
                    .as_ref()
                    .is_some_and(|current| current.is_alive())
                {
                    drop(store);
                    control.failed();
                    return;
                }
                store.control = Some(control.clone());
                store.ramp = None;
                drop(store);
                control.gamma_size(gamma_size());
            }
            zwlr_gamma_control_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch2<ZwlrGammaControlV1, N9State> for GammaData {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwlr_gamma_control_v1::Request::SetGamma { fd } => {
                if !holds_control(resource) {
                    return;
                }
                let Some(ramp) = read_ramp(fd, gamma_size()) else {
                    tracing::debug!("gamma ramp rejected");
                    resource.failed();
                    return;
                };
                if !holds_control(resource) {
                    return;
                }
                lock().ramp = Some(ramp);
                state.needs_redraw = true;
            }
            zwlr_gamma_control_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut N9State, _client: ClientId, resource: &ZwlrGammaControlV1) {
        let mut store = lock();
        if store
            .control
            .as_ref()
            .is_some_and(|current| current == resource)
        {
            store.control = None;
            store.ramp = None;
            drop(store);
            state.needs_redraw = true;
        }
    }
}

fn holds_control(resource: &ZwlrGammaControlV1) -> bool {
    lock()
        .control
        .as_ref()
        .is_some_and(|current| current == resource && current.is_alive())
}

/// Read `3 * size` native-endian `u16`s. Short or unreadable data is `None`.
/// The fd is closed when dropped. `pread` from offset 0, so a memfd left at EOF still works.
fn read_ramp(fd: OwnedFd, size: u32) -> Option<Vec<u16>> {
    let count = (size as usize).checked_mul(3)?;
    let nbytes = count.checked_mul(2)?;
    if nbytes == 0 || nbytes > MAX_RAMP_BYTES {
        return None;
    }
    let bytes = read_exact(&fd, nbytes)?;
    let ramp: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_ne_bytes([chunk[0], chunk[1]]))
        .collect();
    if ramp.len() != count {
        None
    } else {
        Some(ramp)
    }
}

fn read_exact(fd: &OwnedFd, len: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let n = unsafe {
            libc::pread(
                fd.as_raw_fd(),
                buf[filled..].as_mut_ptr().cast(),
                len - filled,
                filled as libc::off_t,
            )
        };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if filled == 0 {
                return read_stream(fd, len);
            }
            return None;
        }
        if n == 0 {
            return None;
        }
        filled += n as usize;
    }
    Some(buf)
}

fn read_stream(fd: &OwnedFd, len: usize) -> Option<Vec<u8>> {
    // Pipe from the client: never block the compositor thread. Data not already
    // in the pipe (EAGAIN) means a failed ramp, as in wlroots.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return None;
        }
    }
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let n = unsafe {
            libc::read(
                fd.as_raw_fd(),
                buf[filled..].as_mut_ptr().cast(),
                len - filled,
            )
        };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        if n == 0 {
            return None;
        }
        filled += n as usize;
    }
    Some(buf)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::{FromRawFd, OwnedFd};

    use super::{middle_sample, read_ramp};

    fn memfd_bytes(bytes: &[u8], rewind: bool) -> OwnedFd {
        let name = std::ffi::CString::new("n9-gamma-test").unwrap();
        let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0, "memfd: {}", std::io::Error::last_os_error());
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(bytes).unwrap();
        if rewind {
            use std::io::Seek;
            file.seek(std::io::SeekFrom::Start(0)).unwrap();
        }
        OwnedFd::from(file)
    }

    #[test]
    fn middle_sample_uses_half_index() {
        let ramp: Vec<u16> = (1..=12).collect();
        assert_eq!(middle_sample(&ramp, 4), Some([3, 7, 11]));
        assert!(middle_sample(&ramp, 3).is_none());
        assert!(middle_sample(&[], 0).is_none());
    }

    #[test]
    fn pread_ignores_eof_offset() {
        let mut bytes = Vec::new();
        for value in [1u16, 2, 3, 4, 5, 6] {
            bytes.extend(value.to_ne_bytes());
        }
        let ramp = read_ramp(memfd_bytes(&bytes, false), 2).unwrap();
        assert_eq!(ramp, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(middle_sample(&ramp, 2), Some([2, 4, 6]));
    }

    #[test]
    fn short_memfd_does_not_parse() {
        assert!(read_ramp(memfd_bytes(&[1, 2, 3, 4], true), 256).is_none());
    }

    #[test]
    fn short_pipe_does_not_parse() {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let mut write_fd = unsafe { File::from_raw_fd(fds[1]) };
        write_fd.write_all(&[1, 2, 3, 4]).unwrap();
        drop(write_fd);
        assert!(read_ramp(read_fd, 256).is_none());
    }

    #[test]
    fn open_pipe_without_data_does_not_block() {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let mut write_fd = unsafe { File::from_raw_fd(fds[1]) };
        write_fd.write_all(&[1, 2, 3, 4]).unwrap();
        // Writer stays open: a blocking read would hang here forever.
        assert!(read_ramp(read_fd, 256).is_none());
        drop(write_fd);
    }

    #[test]
    fn full_pipe_still_parses() {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let mut write_fd = unsafe { File::from_raw_fd(fds[1]) };
        let bytes: Vec<u8> = (0u16..6).flat_map(|v| v.to_ne_bytes()).collect();
        write_fd.write_all(&bytes).unwrap();
        assert_eq!(read_ramp(read_fd, 2).unwrap(), vec![0, 1, 2, 3, 4, 5]);
        drop(write_fd);
    }
}
