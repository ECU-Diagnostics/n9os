// Вибрация во время звонка: input-устройство с force feedback (pm8xxx_vib_ffmemless на Note 9).
// Узел — `N9_VIBRATOR` или первое input* с «vib» в имени (как в n9-notifyd). Нет узла — тихо выходим.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// linux/input-event-codes.h. В libc 0.2 этих констант нет.
const EV_FF: u16 = 0x15;
const FF_RUMBLE: u16 = 0x50;
const STRONG: u16 = 0xC000;
const ON_MS: u64 = 700;
const OFF_MS: u64 = 800;
/// Как автоостановка окна звонка.
const LIMIT: Duration = Duration::from_secs(600);

fn node() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("N9_VIBRATOR") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let mut ents: Vec<_> = std::fs::read_dir("/sys/class/input").ok()?.filter_map(|e| e.ok()).collect();
    ents.sort_by_key(|e| e.file_name().to_string_lossy().strip_prefix("input").and_then(|n| n.parse::<u32>().ok()).unwrap_or(u32::MAX));
    for ent in ents {
        let Ok(name) = std::fs::read_to_string(ent.path().join("name")) else { continue };
        if !name.to_ascii_lowercase().contains("vib") {
            continue;
        }
        let s = ent.file_name().to_string_lossy().into_owned();
        if let Some(n) = s.strip_prefix("input").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            return Some(PathBuf::from(format!("/dev/input/event{n}")));
        }
    }
    None
}

fn write_ff(fd: libc::c_int, id: libc::__s16, value: i32) -> bool {
    let mut ev: libc::input_event = unsafe { std::mem::zeroed() };
    ev.type_ = EV_FF;
    ev.code = id as libc::__u16;
    ev.value = value;
    let want = std::mem::size_of::<libc::input_event>();
    unsafe { libc::write(fd, &ev as *const libc::input_event as *const libc::c_void, want) == want as isize }
}

/// Загружает один эффект RUMBLE длиной ON_MS; id или None.
fn upload(fd: libc::c_int) -> Option<libc::__s16> {
    let mut e: libc::ff_effect = unsafe { std::mem::zeroed() };
    e.type_ = FF_RUMBLE;
    e.id = -1;
    e.replay.length = ON_MS as u16;
    let rumble = libc::ff_rumble_effect { strong_magnitude: STRONG, weak_magnitude: 0 };
    // libc кладёт union в массив: rumble — первый член, с начала `u`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            &rumble as *const libc::ff_rumble_effect as *const u8,
            std::ptr::addr_of_mut!(e.u).cast::<u8>(),
            std::mem::size_of::<libc::ff_rumble_effect>(),
        );
    }
    let cmd = libc::_IOW::<libc::ff_effect>(b'E' as u32, 0x80);
    let rc = unsafe { libc::ioctl(fd, cmd, &mut e as *mut libc::ff_effect) };
    (rc >= 0 && e.id >= 0).then_some(e.id)
}

/// Поток: 0,7 с вибро, 0,8 с пауза, пока не выставлен `stop` (или 10 мин).
pub fn ring(stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Some(path) = node() else {
            eprintln!("n9-clock: вибромотор не найден");
            return;
        };
        let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(&path) else {
            eprintln!("n9-clock: нет доступа к {}", path.display());
            return;
        };
        use std::os::unix::io::AsRawFd;
        let fd = file.as_raw_fd();
        let Some(id) = upload(fd) else {
            eprintln!("n9-clock: вибро: эффект не загрузился");
            return;
        };
        let t0 = Instant::now();
        while !stop.load(Ordering::Relaxed) && t0.elapsed() < LIMIT {
            if !write_ff(fd, id, 1) {
                break;
            }
            std::thread::sleep(Duration::from_millis(ON_MS + OFF_MS));
        }
        let _ = write_ff(fd, id, 0);
        // EVIOCRMFF: id передаётся значением.
        unsafe {
            let _ = libc::ioctl(fd, libc::_IOW::<i32>(b'E' as u32, 0x81), id as libc::c_ulong);
        }
    });
}
