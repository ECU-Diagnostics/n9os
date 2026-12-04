//! Open libinput without grabbing the power and volume evdev nodes.
//!
//! `open_restricted` that returns `Err` is not followed by `close_restricted`,
//! so the fd is dropped here. Libinput then does not `EVIOCGRAB` the device
//! and n9-powerd can read it.

use std::{
    fs::OpenOptions,
    os::unix::{fs::OpenOptionsExt, io::OwnedFd},
    path::Path,
};

use smithay::reexports::input::{Libinput, LibinputInterface};

use smithay::reexports::rustix::ioctl::{self, Opcode};

const EV_KEY: u8 = 0x01;
const EV_REL: u8 = 0x02;
const EV_ABS: u8 = 0x03;
const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
/// BTN_LEFT. Мышь без кнопки (трекбол-колесо, кнопки громкости на REL) не пускаем.
const BTN_LEFT: u16 = 0x110;
const REL_BYTES: usize = 2;
const ABS_X: u16 = 0x00;
const ABS_MT_POSITION_X: u16 = 0x35;
const KEY_ENTER: u16 = 28;
const KEY_A: u16 = 30;
const ABS_BYTES: usize = 8;
const KEY_BYTES: usize = 96;

struct N9Libinput;

impl LibinputInterface for N9Libinput {
    fn open_restricted(&mut self, path: &Path, flags: i32) -> Result<OwnedFd, i32> {
        // Libinput asks for O_RDWR|O_CLOEXEC|O_NONBLOCK. Force that set.
        let flags = (flags & !libc::O_ACCMODE) | libc::O_RDWR | libc::O_CLOEXEC | libc::O_NONBLOCK;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(flags)
            .open(path)
            .map_err(|err| err.raw_os_error().unwrap_or(libc::EPERM))?;
        let fd: OwnedFd = file.into();
        let abs = abs_bits(&fd);
        let keys = key_bits(&fd);
        let rel = rel_bits(&fd);
        if device_allowed(&abs, &keys) || mouse_allowed(&rel, &keys) {
            Ok(fd)
        } else {
            tracing::debug!(path = %path.display(), "leaving input device ungrabbed");
            Err(libc::EPERM)
        }
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        drop(fd);
    }
}

pub fn open_libinput(seat_name: &str) -> Result<Libinput, String> {
    if seat_name.bytes().any(|byte| byte == 0) {
        return Err("seat name contains an interior NUL".to_string());
    }
    let mut libinput = Libinput::new_with_udev(N9Libinput);
    libinput
        .udev_assign_seat(seat_name)
        .map_err(|_| format!("udev_assign_seat failed for seat {seat_name}"))?;
    Ok(libinput)
}

fn abs_bits(fd: &OwnedFd) -> [u8; ABS_BYTES] {
    // EVIOCGBIT(EV_ABS, 8) == _IOR('E', 0x20 + EV_ABS, [u8; 8]).
    const OPCODE: Opcode = ioctl::opcode::read::<[u8; ABS_BYTES]>(b'E', 0x20 + EV_ABS);
    unsafe { ioctl::ioctl(fd, ioctl::Getter::<OPCODE, [u8; ABS_BYTES]>::new()).unwrap_or([0; ABS_BYTES]) }
}

fn rel_bits(fd: &OwnedFd) -> [u8; REL_BYTES] {
    const OPCODE: Opcode = ioctl::opcode::read::<[u8; REL_BYTES]>(b'E', 0x20 + EV_REL);
    unsafe { ioctl::ioctl(fd, ioctl::Getter::<OPCODE, [u8; REL_BYTES]>::new()).unwrap_or([0; REL_BYTES]) }
}

fn key_bits(fd: &OwnedFd) -> [u8; KEY_BYTES] {
    const OPCODE: Opcode = ioctl::opcode::read::<[u8; KEY_BYTES]>(b'E', 0x20 + EV_KEY);
    unsafe { ioctl::ioctl(fd, ioctl::Getter::<OPCODE, [u8; KEY_BYTES]>::new()).unwrap_or([0; KEY_BYTES]) }
}

fn device_allowed(abs: &[u8], keys: &[u8]) -> bool {
    if bit_set(abs, ABS_X) || bit_set(abs, ABS_MT_POSITION_X) {
        return true;
    }
    let broad_keyboard = (bit_set(keys, KEY_A) || bit_set(keys, KEY_ENTER)) && count_bits(keys) > 20;
    broad_keyboard
}

/// USB/Bluetooth мышь: относительные X и Y и левая кнопка. Раньше такой узел
/// отклонялся (ни ABS, ни букв), и мышь не работала вовсе.
fn mouse_allowed(rel: &[u8], keys: &[u8]) -> bool {
    bit_set(rel, REL_X) && bit_set(rel, REL_Y) && bit_set(keys, BTN_LEFT)
}

fn bit_set(bits: &[u8], code: u16) -> bool {
    let index = code as usize;
    bits.get(index / 8)
        .is_some_and(|byte| byte & (1 << (index % 8)) != 0)
}

fn count_bits(bits: &[u8]) -> u32 {
    bits.iter().map(|byte| byte.count_ones()).sum()
}

#[cfg(test)]
mod tests {
    use super::{ABS_MT_POSITION_X, ABS_X, BTN_LEFT, KEY_A, KEY_ENTER, REL_X, REL_Y, device_allowed, mouse_allowed};

    fn bits(codes: &[u16], len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for code in codes {
            let index = *code as usize;
            out[index / 8] |= 1 << (index % 8);
        }
        out
    }

    #[test]
    fn touch_and_abs_pointer_open() {
        assert!(device_allowed(&bits(&[ABS_MT_POSITION_X], 8), &bits(&[], 96)));
        assert!(device_allowed(&bits(&[ABS_X], 8), &bits(&[], 96)));
    }

    #[test]
    fn power_and_volume_stay_closed() {
        let keys = bits(&[113, 114, 115, 116, 142, 143], 96);
        assert!(!device_allowed(&bits(&[], 8), &keys));
    }

    #[test]
    fn keyboard_needs_a_letter_and_more_than_twenty_keys() {
        let mut twenty: Vec<u16> = (1..20).collect();
        twenty.push(KEY_A);
        assert_eq!(twenty.len(), 20);
        assert!(!device_allowed(&bits(&[], 8), &bits(&twenty, 96)));
        twenty.push(KEY_ENTER);
        assert!(device_allowed(&bits(&[], 8), &bits(&twenty, 96)));
        assert!(!device_allowed(&bits(&[], 8), &bits(&[KEY_ENTER, 1, 2], 96)));
    }

    #[test]
    fn usb_and_bt_mouse_open() {
        // Обычная мышь: REL_X, REL_Y, REL_WHEEL (8), BTN_LEFT/RIGHT/MIDDLE.
        let rel = bits(&[REL_X, REL_Y, 8], 2);
        let keys = bits(&[BTN_LEFT, BTN_LEFT + 1, BTN_LEFT + 2], 96);
        assert!(!device_allowed(&bits(&[], 8), &keys), "старый фильтр мышь не пускал");
        assert!(mouse_allowed(&rel, &keys));
    }

    #[test]
    fn rel_without_button_or_axis_stays_closed() {
        // Колёсико громкости/джойстик без кнопки и узел только с REL_X не мышь.
        assert!(!mouse_allowed(&bits(&[REL_X, REL_Y], 2), &bits(&[115, 114], 96)));
        assert!(!mouse_allowed(&bits(&[REL_X], 2), &bits(&[BTN_LEFT], 96)));
        assert!(!mouse_allowed(&bits(&[], 2), &bits(&[], 96)));
    }
}
