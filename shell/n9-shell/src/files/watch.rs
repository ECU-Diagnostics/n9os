// Наблюдение за каталогами через inotify без опроса: поток спит в poll() на [inotify, eventfd].
// События склеиваются (debounce ~60 мс) в набор изменившихся каталогов, затем будится владелец.
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MASK: u32 = (libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE | libc::IN_ATTRIB | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) as u32;
const DEBOUNCE_MS: i32 = 60;

struct Shared {
    wd: Mutex<HashMap<i32, PathBuf>>,
    changed: Mutex<HashSet<PathBuf>>,
    quit: AtomicBool,
    waker: Arc<dyn Fn() + Send + Sync>,
}

pub struct Watcher {
    ifd: i32,
    efd: i32,
    sh: Arc<Shared>,
    by_path: HashMap<PathBuf, i32>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    pub fn new(waker: Arc<dyn Fn() + Send + Sync>) -> Option<Watcher> {
        let ifd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if ifd < 0 {
            return None;
        }
        let efd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
        if efd < 0 {
            unsafe { libc::close(ifd) };
            return None;
        }
        let sh = Arc::new(Shared { wd: Mutex::new(HashMap::new()), changed: Mutex::new(HashSet::new()), quit: AtomicBool::new(false), waker });
        let s2 = sh.clone();
        let th = std::thread::Builder::new().name("n9-inotify".into()).spawn(move || run(s2, ifd, efd)).ok()?;
        Some(Watcher { ifd, efd, sh, by_path: HashMap::new(), th: Some(th) })
    }

    pub fn add(&mut self, dir: &Path) -> bool {
        if self.by_path.contains_key(dir) {
            return true;
        }
        let Ok(c) = CString::new(dir.as_os_str().as_bytes()) else { return false };
        let wd = unsafe { libc::inotify_add_watch(self.ifd, c.as_ptr(), MASK) };
        if wd < 0 {
            return false;
        }
        self.sh.wd.lock().unwrap().insert(wd, dir.to_path_buf());
        self.by_path.insert(dir.to_path_buf(), wd);
        true
    }

    pub fn remove(&mut self, dir: &Path) {
        if let Some(wd) = self.by_path.remove(dir) {
            self.sh.wd.lock().unwrap().remove(&wd);
            unsafe { libc::inotify_rm_watch(self.ifd, wd) };
        }
    }

    /// Оставить наблюдение только за перечисленными каталогами.
    pub fn retain_only(&mut self, keep: &HashSet<PathBuf>) {
        let drop: Vec<PathBuf> = self.by_path.keys().filter(|p| !keep.contains(*p)).cloned().collect();
        for p in drop {
            self.remove(&p);
        }
        for p in keep {
            self.add(p);
        }
    }

    pub fn watching(&self) -> usize {
        self.by_path.len()
    }

    /// Каталоги, изменившиеся с прошлого вызова.
    pub fn take_changed(&self) -> Vec<PathBuf> {
        let mut g = self.sh.changed.lock().unwrap();
        g.drain().collect()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.sh.quit.store(true, Ordering::SeqCst);
        let one: u64 = 1;
        unsafe { libc::write(self.efd, &one as *const u64 as *const _, 8) };
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
        unsafe {
            libc::close(self.ifd);
            libc::close(self.efd);
        }
    }
}

fn drain(sh: &Shared, ifd: i32, buf: &mut [u8]) -> bool {
    let mut any = false;
    loop {
        let n = unsafe { libc::read(ifd, buf.as_mut_ptr() as *mut _, buf.len()) };
        if n <= 0 {
            break;
        }
        let n = n as usize;
        let mut off = 0;
        let wds = sh.wd.lock().unwrap();
        let mut ch = sh.changed.lock().unwrap();
        while off + 16 <= n {
            let wd = i32::from_ne_bytes(buf[off..off + 4].try_into().unwrap());
            let mask = u32::from_ne_bytes(buf[off + 4..off + 8].try_into().unwrap());
            let len = u32::from_ne_bytes(buf[off + 12..off + 16].try_into().unwrap()) as usize;
            if mask & libc::IN_Q_OVERFLOW as u32 != 0 {
                for p in wds.values() {
                    ch.insert(p.clone());
                }
            } else if let Some(p) = wds.get(&wd) {
                ch.insert(p.clone());
                // сам каталог переехал/удалён — сообщаем и родителю
                if mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) as u32 != 0 {
                    if let Some(par) = p.parent() {
                        ch.insert(par.to_path_buf());
                    }
                }
            }
            any = true;
            off += 16 + len;
        }
    }
    any
}

fn run(sh: Arc<Shared>, ifd: i32, efd: i32) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let mut fds = [libc::pollfd { fd: ifd, events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: efd, events: libc::POLLIN, revents: 0 }];
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if sh.quit.load(Ordering::SeqCst) || fds[1].revents != 0 {
            return;
        }
        if r < 0 {
            continue;
        }
        if fds[0].revents & libc::POLLIN != 0 {
            let mut any = drain(&sh, ifd, &mut buf);
            // склейка всплеска: пока события идут чаще DEBOUNCE_MS, ждём
            loop {
                let mut f2 = [libc::pollfd { fd: ifd, events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: efd, events: libc::POLLIN, revents: 0 }];
                let r = unsafe { libc::poll(f2.as_mut_ptr(), 2, DEBOUNCE_MS) };
                if f2[1].revents != 0 {
                    return;
                }
                if r > 0 && f2[0].revents & libc::POLLIN != 0 {
                    any |= drain(&sh, ifd, &mut buf);
                } else {
                    break;
                }
            }
            if any {
                (sh.waker)();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn wait<F: Fn() -> bool>(f: F) -> bool {
        for _ in 0..300 {
            if f() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn reports_create_delete_rename_and_stops() {
        let d = std::env::temp_dir().join(format!("n9-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let mut w = Watcher::new(Arc::new(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        }))
        .unwrap();
        assert!(w.add(&d));
        assert!(!w.add(Path::new("/nonexistent-n9-dir")));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(n.load(Ordering::SeqCst), 0, "в простое пробуждений нет");
        std::fs::write(d.join("a.txt"), b"x").unwrap();
        assert!(wait(|| n.load(Ordering::SeqCst) >= 1));
        assert_eq!(w.take_changed(), vec![d.clone()]);
        assert!(w.take_changed().is_empty());
        std::fs::rename(d.join("a.txt"), d.join("b.txt")).unwrap();
        assert!(wait(|| !w.sh.changed.lock().unwrap().is_empty()));
        w.take_changed();
        std::fs::remove_file(d.join("b.txt")).unwrap();
        assert!(wait(|| !w.sh.changed.lock().unwrap().is_empty()));
        w.take_changed();
        // всплеск из 50 файлов склеивается в малое число пробуждений
        let before = n.load(Ordering::SeqCst);
        for i in 0..50 {
            std::fs::write(d.join(format!("f{i}")), b"x").unwrap();
        }
        assert!(wait(|| n.load(Ordering::SeqCst) > before));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(n.load(Ordering::SeqCst) - before <= 5);
        w.remove(&d);
        assert_eq!(w.watching(), 0);
        drop(w); // поток завершается (join не зависает)
        let _ = std::fs::remove_dir_all(&d);
    }
}
