//! Offscreen-кадры панели (1080×2244, N9_SIZE=WxH переопределяет) — главная проверка вида, без Wayland.
//! Время кадра — `DEMO_NOW_MS`, не системные часы: подписи дат не плавают от TZ.
//! Буфер tiny-skia премультиплицирован. UI почти непрозрачный, в PNG пишем байты как есть.

use crate::model::demo;
use crate::model::{Message, ScreenId};
use crate::pen::{self, Pen};
use crate::phone;
use crate::store::Store;
use crate::theme;
use crate::timefmt;
use crate::ui_list::ListUi;
use crate::ui_thread::ThreadUi;
use crate::ui_ussd::UssdUi;
use n9_gfx::Gfx;
use std::path::Path;
use tiny_skia::Pixmap;


/// Кадр экрана. CPU (Canvas по буферу) по умолчанию; `N9_GPU=1` — GPU offscreen (`GpuOff`, на ПК только llvmpipe).
pub fn render(screen: ScreenId) -> Pixmap {
    let (w, h) = n9_gfx::panel::dump_size();
    let mut gfx = match Gfx::new() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("n9-sms: шрифты n9-gfx: {e}");
            return blank();
        }
    };
    let drawer = match build(screen) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("n9-sms: кадр: {e}");
            return blank();
        }
    };
    let mut drawer = drawer;
    let mut draw = |p: &mut Pen| {
        p.clear(theme::BG);
        match &mut drawer {
            Scr::List(u) => u.draw(p),
            Scr::Thread(u) => u.draw(p),
            Scr::Ussd(u) => u.draw(p),
        }
    };
    let data = if n9_gfx::present::gpu_explicit() {
        match gpu_frame(&mut gfx, &mut draw) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("n9-sms: GPU-кадр не удался ({e}); CPU");
                pen::render_cpu(&mut gfx, w, h, &mut draw)
            }
        }
    } else {
        pen::render_cpu(&mut gfx, w, h, &mut draw)
    };
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h).expect("размер")).unwrap_or_else(blank)
}

#[allow(non_snake_case)]
fn gpu_frame(gfx: &mut Gfx, draw: &mut dyn FnMut(&mut Pen)) -> Result<Vec<u8>, String> {
    let (W, H) = n9_gfx::panel::dump_size();
    let mut off = n9_gfx::present::GpuOff::new(W, H, gfx)?;
    eprintln!("n9-sms: dump через GPU ({})", off.renderer());
    let mut out = vec![0u8; (W * H * 4) as usize];
    off.frame(W, H, 1.0, gfx, |c| draw(&mut Pen::new(c)), &mut out)?;
    Ok(out)
}

fn demo_title(peer: &str, fallback: String) -> String {
    match peer {
        demo::PEER_MAMA => "Мама".into(),
        demo::PEER_ANYA => "Аня".into(),
        demo::PEER_OK => "Нурлан".into(),
        _ => fallback,
    }
}

#[allow(non_snake_case)]
fn blank() -> Pixmap {
    let (W, H) = n9_gfx::panel::dump_size();
    let mut pm = Pixmap::new(W, H).unwrap_or_else(|| Pixmap::new(1, 1).expect("pixmap"));
    pm.fill(tiny_skia::Color::from_rgba8(theme::BG[0], theme::BG[1], theme::BG[2], 255));
    pm
}

enum Scr {
    List(ListUi),
    Thread(ThreadUi),
    Ussd(UssdUi),
}

fn build(screen: ScreenId) -> Result<Scr, String> {
    let mut store = Store::open_memory().map_err(|e| e.to_string())?;
    store.seed_demo().map_err(|e| e.to_string())?;
    let now = timefmt::DEMO_NOW_MS;
    Ok(match screen {
        ScreenId::List => {
            let mut convs = store.conversations().unwrap_or_default();
            for c in &mut convs {
                c.title = demo_title(&c.peer, c.title.clone());
            }
            Scr::List(ListUi::new(&convs, now))
        }
        ScreenId::Thread => {
            let peer = demo::PEER_MAMA;
            let msgs = store.messages(peer).unwrap_or_default();
            let title = demo_title(peer, phone::display(peer));
            Scr::Thread(ThreadUi::from_messages(peer, &title, &msgs, now))
        }
        ScreenId::New => Scr::Thread(ThreadUi::new_conversation()),
        // Демо-ответ, без шины и без Initiate.
        ScreenId::Ussd => Scr::Ussd(UssdUi::demo()),
    })
}

pub fn write_png(pm: &Pixmap, path: &Path) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("не создал {}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), pm.width(), pm.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| format!("png: {e}"))?;
    // RGBA как в буфере, без разворота премультипликации.
    writer.write_image_data(pm.data()).map_err(|e| format!("png: {e}"))?;
    writer.finish().map_err(|e| format!("png: {e}"))?;
    Ok(())
}

pub fn dump_to(path: &Path, screen: ScreenId) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("каталог {}: {e}", parent.display()))?;
        }
    }
    let pm = render(screen);
    write_png(&pm, path)
}

/// Кадр по имени: экраны `list|thread|new|ussd`, а также `mms` и подписи доставки.
/// Новые кадры — только CPU, ветка `N9_GPU=1` не вызывается.
pub fn render_named(name: &str) -> Pixmap {
    let key = name.strip_suffix(".png").unwrap_or(name);
    match key {
        "list" => render(ScreenId::List),
        "thread" => render(ScreenId::Thread),
        "new" => render(ScreenId::New),
        "ussd" => render(ScreenId::Ussd),
        "mms" => present_cpu(Scr::Thread(ThreadUi::demo_mms())),
        "delivered" => present_cpu(Scr::Thread(delivery_ui("delivered"))),
        "undelivered" => present_cpu(Scr::Thread(delivery_ui("undelivered"))),
        "pending" => present_cpu(Scr::Thread(delivery_ui("pending"))),
        "failed" => present_cpu(Scr::Thread(delivery_ui("failed"))),
        _ => blank(),
    }
}

/// Беседа с исходящим заданного статуса. Подпись берётся из `ThreadUi`.
fn delivery_ui(status: &str) -> ThreadUi {
    let now = timefmt::DEMO_NOW_MS;
    let peer = demo::PEER_MAMA;
    let incoming = Message {
        id: 1,
        peer: peer.into(),
        body: "Привет".into(),
        ts_ms: now - 60_000,
        outgoing: false,
        read: true,
        mm_path: None,
        status: "received".into(),
    };
    let outgoing = Message {
        id: 2,
        peer: peer.into(),
        body: "Проверка доставки".into(),
        ts_ms: now,
        outgoing: true,
        read: true,
        mm_path: None,
        status: status.into(),
    };
    let title = demo_title(peer, phone::display(peer));
    ThreadUi::from_messages(peer, &title, &[incoming, outgoing], now)
}

#[allow(non_snake_case)]
fn present_cpu(mut drawer: Scr) -> Pixmap {
    let (W, H) = n9_gfx::panel::dump_size();
    let mut gfx = match Gfx::new() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("n9-sms: шрифты n9-gfx: {e}");
            return blank();
        }
    };
    let data = pen::render_cpu(&mut gfx, W, H, |p| {
        p.clear(theme::BG);
        match &mut drawer {
            Scr::List(u) => u.draw(p),
            Scr::Thread(u) => u.draw(p),
            Scr::Ussd(u) => u.draw(p),
        }
    });
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(W, H).expect("размер")).unwrap_or_else(blank)
}

/// `list.png`, `thread.png`, `new.png`, `ussd.png` и кадры MMS/доставки в `dir`.
/// Шина не открывается. `N9_GPU` не включаем.
pub fn dump_all(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("каталог {}: {e}", dir.display()))?;
    dump_to(&dir.join("list.png"), ScreenId::List)?;
    dump_to(&dir.join("thread.png"), ScreenId::Thread)?;
    dump_to(&dir.join("new.png"), ScreenId::New)?;
    dump_to(&dir.join("ussd.png"), ScreenId::Ussd)?;
    for name in ["mms", "delivered", "undelivered", "pending", "failed"] {
        let pm = render_named(name);
        write_png(&pm, &dir.join(format!("{name}.png")))?;
    }
    Ok(())
}
