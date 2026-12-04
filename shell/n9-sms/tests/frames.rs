//! Кадры 1080×2244. Текст времени не сравниваем: подпись зависит от часового пояса.
//! Светлая Breeze: фон #eff0f1, исходящий PRIMARY #3daee9, входящий TILE #d6dbdf.
use n9_sms::dump;
use n9_sms::model::ScreenId;

/// Заливка внутри пузыря точная; допуск 12 — на сглаженный край, не вместо проверки.
const TOL: u8 = 12;

fn count_near(pm: &tiny_skia::Pixmap, rgb: [u8; 3], tol: u8) -> usize {
    pm.data()
        .chunks_exact(4)
        .filter(|px| {
            px[3] > 200
                && px[0].abs_diff(rgb[0]) <= tol
                && px[1].abs_diff(rgb[1]) <= tol
                && px[2].abs_diff(rgb[2]) <= tol
        })
        .count()
}

#[test]
fn list_frame_size_and_background() {
    let pm = dump::render(ScreenId::List);
    assert_eq!(pm.width(), 1080);
    assert_eq!(pm.height(), 2244);
    let bg = count_near(&pm, [239, 240, 241], TOL);
    assert!(bg > 10_000, "фон списка #eff0f1: {bg}");
}

#[test]
fn thread_frame_has_outgoing_and_incoming() {
    let pm = dump::render(ScreenId::Thread);
    let primary = count_near(&pm, [61, 174, 233], TOL);
    let tile = count_near(&pm, [214, 219, 223], TOL);
    assert!(primary >= 500, "исходящий пузырь PRIMARY #3daee9: {primary}");
    assert!(tile >= 500, "входящий пузырь TILE #d6dbdf: {tile}");
}

#[test]
fn new_frame_size_and_background() {
    let pm = dump::render(ScreenId::New);
    assert_eq!(pm.width(), 1080);
    assert_eq!(pm.height(), 2244);
    let bg = count_near(&pm, [239, 240, 241], TOL);
    assert!(bg > 10_000, "фон новой беседы #eff0f1: {bg}");
}

#[test]
fn dump_all_writes_pngs() {
    let dir = std::env::temp_dir().join(format!("n9-sms-frames-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    struct Rm(std::path::PathBuf);
    impl Drop for Rm {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _rm = Rm(dir.clone());
    dump::dump_all(&dir).expect("dump_all");
    for name in ["list.png", "thread.png", "new.png", "ussd.png"] {
        let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(bytes.starts_with(b"\x89PNG"), "{name}: нет подписи PNG");
        assert!(bytes.len() > 1000, "{name}: {} байт", bytes.len());
    }
}

#[test]
fn mms_and_delivery_png_headers() {
    let dir = std::env::temp_dir().join(format!("n9-sms-mms-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    struct Rm(std::path::PathBuf);
    impl Drop for Rm {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _rm = Rm(dir.clone());
    dump::dump_all(&dir).expect("dump");
    const SIG: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    for name in ["mms", "delivered", "undelivered", "pending", "failed"] {
        let pm = dump::render_named(name);
        assert_eq!(pm.width(), 1080, "{name}");
        assert_eq!(pm.height(), 2244, "{name}");
        let bytes = std::fs::read(dir.join(format!("{name}.png"))).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(bytes.len() > 64, "{name}: {} байт", bytes.len());
        assert!(bytes.starts_with(&SIG), "{name}: нет подписи PNG");
    }
}
