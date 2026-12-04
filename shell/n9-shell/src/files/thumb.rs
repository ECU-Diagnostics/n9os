// Миниатюры изображений: ленивая загрузка в одном фоновом потоке, кэш в памяти с лимитом (LRU),
// «отрицательный» кэш для битых файлов. Поток спит на Condvar — в простое ни кадров, ни CPU.
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use tiny_skia::Pixmap;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub path: PathBuf,
    pub mtime: i64,
    /// Сторона квадрата, в который вписана миниатюра, физические px.
    pub px: u32,
}

const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: u64 = 40_000_000;

/// Уменьшение RGBA (непремультиплицированного или премультиплицированного — усредняем как есть) до вписывания в px×px.
pub fn fit_down(rgba: &[u8], w: u32, h: u32, px: u32) -> Option<Pixmap> {
    if w == 0 || h == 0 || px == 0 {
        return None;
    }
    let k = (px as f32 / w.max(h) as f32).min(1.0);
    let (ow, oh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
    let mut pm = Pixmap::new(ow, oh)?;
    let dst = pm.data_mut();
    let (sx, sy) = (w as f32 / ow as f32, h as f32 / oh as f32);
    for y in 0..oh {
        let (y0, y1) = ((y as f32 * sy) as u32, (((y + 1) as f32 * sy).ceil() as u32).clamp(1, h));
        for x in 0..ow {
            let (x0, x1) = ((x as f32 * sx) as u32, (((x + 1) as f32 * sx).ceil() as u32).clamp(1, w));
            let mut acc = [0u32; 4];
            let mut cnt = 0u32;
            for yy in y0..y1.max(y0 + 1).min(h) {
                for xx in x0..x1.max(x0 + 1).min(w) {
                    let o = ((yy * w + xx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += rgba[o + c] as u32;
                    }
                    cnt += 1;
                }
            }
            let o = ((y * ow + x) * 4) as usize;
            for c in 0..4 {
                dst[o + c] = (acc[c] / cnt.max(1)) as u8;
            }
        }
    }
    Some(pm)
}

fn png_dims(d: &[u8]) -> Option<(u32, u32)> {
    if d.len() < 24 || &d[1..4] != b"PNG" {
        return None;
    }
    Some((u32::from_be_bytes(d[16..20].try_into().ok()?), u32::from_be_bytes(d[20..24].try_into().ok()?)))
}

/// Растр миниатюры файла: PNG (tiny-skia) или JPEG (свой декодер). None — не получилось (битый, слишком большой, не тот формат).
pub fn render(path: &Path, px: u32) -> Option<Pixmap> {
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() || md.len() == 0 || md.len() > MAX_FILE {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    if data.len() > 8 && &data[1..4] == b"PNG" {
        let (w, h) = png_dims(&data)?;
        if (w as u64) * (h as u64) > MAX_PIXELS {
            return None;
        }
        let pm = Pixmap::decode_png(&data).ok()?;
        return fit_down(pm.data(), pm.width(), pm.height(), px);
    }
    if data.len() > 3 && data[0] == 0xFF && data[1] == 0xD8 {
        let dec = super::jpeg::decode(&data, px).ok()?;
        return fit_down(&dec.rgba, dec.w, dec.h, px);
    }
    None
}

enum Slot {
    Ready(Pixmap),
    Failed,
}

struct Shared {
    q: Mutex<VecDeque<Key>>,
    cv: Condvar,
    done: Mutex<Vec<(Key, Option<Pixmap>)>>,
    quit: AtomicBool,
    waker: Arc<dyn Fn() + Send + Sync>,
}

pub struct Thumbs {
    sh: Arc<Shared>,
    cache: HashMap<Key, (Slot, u64)>,
    inflight: Vec<Key>,
    bytes: usize,
    limit: usize,
    tick: u64,
}

impl Thumbs {
    pub fn new(limit_bytes: usize, waker: Arc<dyn Fn() + Send + Sync>) -> Thumbs {
        let sh = Arc::new(Shared { q: Mutex::new(VecDeque::new()), cv: Condvar::new(), done: Mutex::new(vec![]), quit: AtomicBool::new(false), waker });
        let s2 = sh.clone();
        std::thread::Builder::new()
            .name("n9-thumbs".into())
            .spawn(move || worker(s2))
            .ok();
        Thumbs { sh, cache: HashMap::new(), inflight: vec![], bytes: 0, limit: limit_bytes, tick: 0 }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Готовая миниатюра (и отметка «использовалась сейчас»). None — ещё грузится или файл не картинка.
    pub fn get(&mut self, k: &Key) -> Option<&Pixmap> {
        self.tick += 1;
        let t = self.tick;
        match self.cache.get_mut(k) {
            Some((Slot::Ready(p), used)) => {
                *used = t;
                Some(&*p)
            }
            _ => None,
        }
    }

    pub fn failed(&self, k: &Key) -> bool {
        matches!(self.cache.get(k), Some((Slot::Failed, _)))
    }

    /// Что нужно прямо сейчас (в порядке важности). Очередь заменяется целиком: ушедшее из видимости не декодируется.
    pub fn want(&mut self, keys: Vec<Key>) {
        let fresh: VecDeque<Key> = keys.into_iter().filter(|k| !self.cache.contains_key(k) && !self.inflight.contains(k)).collect();
        let mut q = self.sh.q.lock().unwrap();
        let changed = *q != fresh;
        *q = fresh;
        drop(q);
        if changed {
            self.sh.cv.notify_one();
        }
    }

    /// Забрать результаты потока в кэш; true — что-то новое (нужна перерисовка).
    pub fn pump(&mut self) -> bool {
        let done = std::mem::take(&mut *self.sh.done.lock().unwrap());
        if done.is_empty() {
            return false;
        }
        for (k, pm) in done {
            self.inflight.retain(|x| x != &k);
            self.tick += 1;
            match pm {
                Some(p) => {
                    self.bytes += p.data().len();
                    self.cache.insert(k, (Slot::Ready(p), self.tick));
                }
                None => {
                    self.cache.insert(k, (Slot::Failed, self.tick));
                }
            }
        }
        self.evict();
        true
    }

    fn evict(&mut self) {
        while self.bytes > self.limit || self.cache.len() > 4096 {
            let Some(oldest) = self.cache.iter().min_by_key(|(_, (_, u))| *u).map(|(k, _)| k.clone()) else { break };
            if let Some((Slot::Ready(p), _)) = self.cache.remove(&oldest) {
                self.bytes -= p.data().len();
            }
        }
    }

    pub fn set_limit(&mut self, bytes: usize) {
        self.limit = bytes;
        self.evict();
    }

    /// Забыть всё про файл (изменился на диске).
    pub fn forget(&mut self, path: &Path) {
        let keys: Vec<Key> = self.cache.keys().filter(|k| k.path == path).cloned().collect();
        for k in keys {
            if let Some((Slot::Ready(p), _)) = self.cache.remove(&k) {
                self.bytes -= p.data().len();
            }
        }
    }

    #[cfg(test)]
    pub fn insert_for_test(&mut self, k: Key, pm: Pixmap) {
        self.bytes += pm.data().len();
        self.tick += 1;
        self.cache.insert(k, (Slot::Ready(pm), self.tick));
        self.evict();
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.sh.quit.store(true, Ordering::SeqCst);
        self.sh.cv.notify_all();
    }
}

fn worker(sh: Arc<Shared>) {
    loop {
        let key = {
            let mut q = sh.q.lock().unwrap();
            loop {
                if sh.quit.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(k) = q.pop_front() {
                    break k;
                }
                q = sh.cv.wait(q).unwrap();
            }
        };
        let pm = render(&key.path, key.px);
        sh.done.lock().unwrap().push((key, pm));
        (sh.waker)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("n9-thumb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_png(p: &Path, w: u32, h: u32) {
        let mut pm = Pixmap::new(w, h).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(200, 40, 40, 255));
        pm.save_png(p).unwrap();
    }

    fn wait_for(t: &mut Thumbs, k: &Key) -> bool {
        for _ in 0..400 {
            t.pump();
            if t.get(k).is_some() || t.failed(k) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn fit_down_keeps_aspect_and_never_upscales() {
        let src = vec![255u8; 400 * 200 * 4];
        let p = fit_down(&src, 400, 200, 100).unwrap();
        assert_eq!((p.width(), p.height()), (100, 50));
        let p = fit_down(&src, 400, 200, 1000).unwrap();
        assert_eq!((p.width(), p.height()), (400, 200));
        assert!(fit_down(&src, 0, 0, 10).is_none());
    }

    #[test]
    fn async_load_png_jpeg_and_failure() {
        let d = tmp("load");
        write_png(&d.join("a.png"), 300, 150);
        std::fs::copy(format!("{}/src/files/testdata/quad_big.jpg", env!("CARGO_MANIFEST_DIR")), d.join("b.jpg")).unwrap();
        std::fs::write(d.join("bad.png"), b"nope").unwrap();
        let woke = Arc::new(AtomicUsize::new(0));
        let w2 = woke.clone();
        let mut t = Thumbs::new(1 << 20, Arc::new(move || {
            w2.fetch_add(1, Ordering::SeqCst);
        }));
        let ka = Key { path: d.join("a.png"), mtime: 1, px: 128 };
        let kb = Key { path: d.join("b.jpg"), mtime: 1, px: 64 };
        let kc = Key { path: d.join("bad.png"), mtime: 1, px: 64 };
        t.want(vec![ka.clone(), kb.clone(), kc.clone()]);
        assert!(wait_for(&mut t, &ka) && wait_for(&mut t, &kb) && wait_for(&mut t, &kc));
        let a = t.get(&ka).unwrap();
        assert_eq!((a.width(), a.height()), (128, 64));
        let b = t.get(&kb).unwrap();
        assert_eq!((b.width(), b.height()), (64, 48));
        assert!(t.failed(&kc) && t.get(&kc).is_none());
        assert!(woke.load(Ordering::SeqCst) >= 3);
        // повторный want готового/битого не ставит в очередь
        t.want(vec![ka.clone(), kc.clone()]);
        assert!(t.sh.q.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn memory_limit_evicts_least_recently_used() {
        let mut t = Thumbs::new(3 * 64 * 64 * 4 + 10, Arc::new(|| {}));
        let mk = |i: u32| Key { path: PathBuf::from(format!("/x/{i}.png")), mtime: 0, px: 64 };
        for i in 0..3 {
            t.insert_for_test(mk(i), Pixmap::new(64, 64).unwrap());
        }
        assert_eq!(t.len(), 3);
        assert!(t.get(&mk(0)).is_some()); // 0 — свежий, 1 — самый старый
        t.insert_for_test(mk(3), Pixmap::new(64, 64).unwrap());
        assert_eq!(t.len(), 3);
        assert!(t.get(&mk(1)).is_none() && t.get(&mk(0)).is_some() && t.get(&mk(3)).is_some());
        assert!(t.bytes() <= 3 * 64 * 64 * 4 + 10);
        t.set_limit(64 * 64 * 4);
        assert_eq!(t.len(), 1);
        t.forget(Path::new("/x/3.png"));
        assert_eq!(t.bytes(), 0);
    }

    #[test]
    fn render_rejects_huge_png_header_and_missing() {
        let d = tmp("huge");
        // IHDR заявляет 20000×20000 — отказ без распаковки
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&20000u32.to_be_bytes());
        png.extend_from_slice(&20000u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        std::fs::write(d.join("h.png"), &png).unwrap();
        assert!(render(&d.join("h.png"), 64).is_none());
        assert!(render(&d.join("none.png"), 64).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
