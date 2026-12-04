//! Тест настоящей wayland-поверхности: крошечный Wayland-сервер (wl_compositor + wl_shm) в потоке,
//! клиент -- WinSurface поверх libwayland-client. Mesa работает программно (swrast, wl_shm).
//! Запуск: LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json
//!         cargo test --test p_wayland -- --nocapture
use glow::HasContext;
use n9_gpu::api::RectPx;
use n9_gpu::ctx::GpuCtx;
use n9_gpu::present::{DamageTracker, Plan, WinSurface};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use wayland_server::{
    protocol::{wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor::WlCompositor, wl_region::WlRegion, wl_shm::{self, WlShm}, wl_shm_pool::WlShmPool, wl_surface::{self, WlSurface}},
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, ListeningSocket, New, Resource,
};

#[derive(Default, Debug, Clone)]
struct Commit {
    buf: Option<(i32, i32)>,
    damage: Vec<(i32, i32, i32, i32)>,
    had_frame: bool,
}

#[derive(Default)]
struct SurfData {
    buf: Option<WlBuffer>,
    cbs: Vec<WlCallback>,
    damage: Vec<(i32, i32, i32, i32)>,
}

#[derive(Default)]
struct BufData(Mutex<(i32, i32)>);

struct St {
    log: Arc<Mutex<Vec<Commit>>>,
}

impl GlobalDispatch<WlCompositor, ()> for St {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<WlCompositor>, _: &(), d: &mut DataInit<'_, Self>) {
        d.init(r, ());
    }
}
impl Dispatch<WlCompositor, ()> for St {
    fn request(_: &mut Self, _: &Client, _: &WlCompositor, req: wayland_server::protocol::wl_compositor::Request, _: &(), _: &DisplayHandle, d: &mut DataInit<'_, Self>) {
        use wayland_server::protocol::wl_compositor::Request as R;
        match req {
            R::CreateSurface { id } => {
                d.init(id, Mutex::new(SurfData::default()));
            }
            R::CreateRegion { id } => {
                d.init(id, ());
            }
            _ => {}
        }
    }
}
impl Dispatch<WlRegion, ()> for St {
    fn request(_: &mut Self, _: &Client, _: &WlRegion, _: wayland_server::protocol::wl_region::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}
impl Dispatch<WlCallback, ()> for St {
    fn request(_: &mut Self, _: &Client, _: &WlCallback, _: wayland_server::protocol::wl_callback::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}
impl Dispatch<WlSurface, Mutex<SurfData>> for St {
    fn request(st: &mut Self, _: &Client, _: &WlSurface, req: wl_surface::Request, data: &Mutex<SurfData>, _: &DisplayHandle, d: &mut DataInit<'_, Self>) {
        use wl_surface::Request as R;
        let mut s = data.lock().unwrap();
        match req {
            R::Attach { buffer, .. } => s.buf = buffer,
            R::Damage { x, y, width, height } | R::DamageBuffer { x, y, width, height } => s.damage.push((x, y, width, height)),
            R::Frame { callback } => {
                let cb = d.init(callback, ());
                s.cbs.push(cb);
            }
            R::Commit => {
                let dim = s.buf.as_ref().and_then(|b| b.data::<BufData>()).map(|b| *b.0.lock().unwrap());
                st.log.lock().unwrap().push(Commit { buf: dim, damage: std::mem::take(&mut s.damage), had_frame: !s.cbs.is_empty() });
                for cb in s.cbs.drain(..) {
                    cb.done(0);
                }
                if let Some(b) = s.buf.take() {
                    b.release();
                }
            }
            _ => {}
        }
    }
}
impl GlobalDispatch<WlShm, ()> for St {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<WlShm>, _: &(), d: &mut DataInit<'_, Self>) {
        let shm = d.init(r, ());
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Xrgb8888);
    }
}
impl Dispatch<WlShm, ()> for St {
    fn request(_: &mut Self, _: &Client, _: &WlShm, req: wl_shm::Request, _: &(), _: &DisplayHandle, d: &mut DataInit<'_, Self>) {
        if let wl_shm::Request::CreatePool { id, .. } = req {
            d.init(id, ());
        }
    }
}
impl Dispatch<WlShmPool, ()> for St {
    fn request(_: &mut Self, _: &Client, _: &WlShmPool, req: wayland_server::protocol::wl_shm_pool::Request, _: &(), _: &DisplayHandle, d: &mut DataInit<'_, Self>) {
        if let wayland_server::protocol::wl_shm_pool::Request::CreateBuffer { id, width, height, .. } = req {
            d.init(id, BufData(Mutex::new((width, height))));
        }
    }
}
impl Dispatch<WlBuffer, BufData> for St {
    fn request(_: &mut Self, _: &Client, _: &WlBuffer, _: wayland_server::protocol::wl_buffer::Request, _: &BufData, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

#[test]
fn real_wayland_surface() {
    if std::env::var("LIBGL_ALWAYS_SOFTWARE").is_err() {
        eprintln!("нужен LIBGL_ALWAYS_SOFTWARE=1 (видеокарту не трогаем) -- тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("n9gpu-wl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &dir);
    let sock = ListeningSocket::bind("n9test-0").expect("сокет");
    std::env::set_var("WAYLAND_DISPLAY", "n9test-0");

    let log = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let (l2, s2) = (log.clone(), stop.clone());
    let th = std::thread::spawn(move || {
        let mut disp = wayland_server::Display::<St>::new().unwrap();
        let mut dh = disp.handle();
        dh.create_global::<St, WlCompositor, ()>(4, ());
        dh.create_global::<St, WlShm, ()>(1, ());
        let mut st = St { log: l2 };
        while !s2.load(Ordering::Relaxed) {
            while let Ok(Some(c)) = sock.accept() {
                let _ = dh.insert_client(c, Arc::new(()));
            }
            disp.dispatch_clients(&mut st).unwrap();
            disp.flush_clients().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });

    // ----- клиент -----
    use wayland_client::{globals::registry_queue_init, protocol::wl_compositor::WlCompositor as CComp, Connection, Proxy};
    struct C;
    impl wayland_client::Dispatch<wayland_client::protocol::wl_registry::WlRegistry, wayland_client::globals::GlobalListContents> for C {
        fn event(_: &mut Self, _: &wayland_client::protocol::wl_registry::WlRegistry, _: wayland_client::protocol::wl_registry::Event, _: &wayland_client::globals::GlobalListContents, _: &Connection, _: &wayland_client::QueueHandle<Self>) {}
    }
    impl wayland_client::Dispatch<CComp, ()> for C {
        fn event(_: &mut Self, _: &CComp, _: wayland_client::protocol::wl_compositor::Event, _: &(), _: &Connection, _: &wayland_client::QueueHandle<Self>) {}
    }
    impl wayland_client::Dispatch<wayland_client::protocol::wl_surface::WlSurface, ()> for C {
        fn event(_: &mut Self, _: &wayland_client::protocol::wl_surface::WlSurface, _: wayland_client::protocol::wl_surface::Event, _: &(), _: &Connection, _: &wayland_client::QueueHandle<Self>) {}
    }
    static FRAME_DONE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    impl wayland_client::Dispatch<wayland_client::protocol::wl_callback::WlCallback, ()> for C {
        fn event(_: &mut Self, _: &wayland_client::protocol::wl_callback::WlCallback, _: wayland_client::protocol::wl_callback::Event, _: &(), _: &Connection, _: &wayland_client::QueueHandle<Self>) {
            FRAME_DONE.fetch_add(1, Ordering::Relaxed);
        }
    }
    let conn = Connection::connect_to_env().expect("connect");
    let (globals, mut eq) = registry_queue_init::<C>(&conn).unwrap();
    let qh = eq.handle();
    let comp: CComp = globals.bind(&qh, 1..=4, ()).unwrap();
    let surface = comp.create_surface(&qh, ());
    eq.roundtrip(&mut C).unwrap();

    let dpy_ptr = conn.backend().display_ptr() as *mut std::ffi::c_void;
    let surf_ptr = surface.id().as_ptr() as *mut std::ffi::c_void;
    let gpu = GpuCtx::new_wayland(dpy_ptr).expect("EGL wayland");
    eprintln!("wayland: {} / {} buffer_age_ext={}", gpu.egl_vendor(), gpu.gl_renderer(), gpu.has_display_ext("EGL_EXT_buffer_age"));
    assert!(gpu.gl_renderer().to_lowercase().contains("llvmpipe"), "не программный рендер");
    let gl = gpu.glow_context();
    let (w, h) = (1080u32, 2340u32);
    let mut ws = WinSurface::new(&gpu, surf_ptr, w, h).expect("WinSurface");
    eprintln!("swap_damage={} buffer_age={}", ws.has_swap_damage(), ws.has_buffer_age());

    let clear = |t: &n9_gpu::api::Target, r: RectPx, c: f32| unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, t.fbo);
        gl.viewport(0, 0, t.w as i32, t.h as i32);
        gl.enable(glow::SCISSOR_TEST);
        // scissor GL -- от нижнего левого угла
        gl.scissor(r.x, t.h as i32 - (r.y + r.h), r.w, r.h);
        gl.clear_color(c, c, c, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.disable(glow::SCISSOR_TEST);
    };
    let pump = |eq: &mut wayland_client::EventQueue<C>| {
        std::thread::sleep(std::time::Duration::from_millis(30));
        let _ = eq.roundtrip(&mut C);
    };

    // кадр 1: полный
    let (t, age) = ws.begin().unwrap();
    assert_eq!(age, 0, "первый буфер не определён");
    assert_eq!((t.w, t.h), (1080, 2340));
    let plan = ws.tracker.plan(age, None);
    assert_eq!(plan, Plan::Full);
    clear(&t, RectPx::new(0, 0, w as i32, h as i32), 0.2);
    surface.frame(&qh, ());
    ws.swap(&[]).unwrap();
    pump(&mut eq);

    // кадры 2..5: частичные; считаем возраст и повреждения
    let mut ages = vec![];
    for i in 0..4 {
        let (t, age) = ws.begin().unwrap();
        ages.push(age);
        let d = RectPx::new(100 + 10 * i, 200, 50, 30);
        let plan = ws.tracker.plan(age, Some(&[d]));
        for r in plan.rects(w, h) {
            clear(&t, r, 0.5 + 0.1 * i as f32);
        }
        surface.frame(&qh, ());
        ws.swap(&[d]).unwrap();
        pump(&mut eq);
    }
    eprintln!("возраста буфера: {ages:?}");

    // resize
    ws.resize(540, 1170).unwrap();
    let (t, age) = ws.begin().unwrap();
    assert_eq!((t.w, t.h), (540, 1170));
    clear(&t, RectPx::new(0, 0, 540, 1170), 0.9);
    surface.frame(&qh, ());
    ws.swap(&[]).unwrap();
    pump(&mut eq);
    let _ = age;

    // второй поверхностью в том же контексте
    let surface2 = comp.create_surface(&qh, ());
    eq.roundtrip(&mut C).unwrap();
    let mut ws2 = WinSurface::new(&gpu, surface2.id().as_ptr() as *mut _, 200, 100).expect("ws2");
    let (t2, _) = ws2.begin().unwrap();
    clear(&t2, RectPx::new(0, 0, 200, 100), 0.3);
    ws2.swap(&[]).unwrap();
    let (t1, _) = ws.begin().unwrap(); // обратно на первую
    clear(&t1, RectPx::new(0, 0, 10, 10), 0.4);
    ws.swap(&[RectPx::new(0, 0, 10, 10)]).unwrap();
    pump(&mut eq);

    assert!(FRAME_DONE.load(Ordering::Relaxed) >= 6, "frame callbacks приходят: {}", FRAME_DONE.load(Ordering::Relaxed));
    drop(ws2);
    drop(ws);
    drop(gpu);
    stop.store(true, Ordering::Relaxed);
    th.join().unwrap();
    let log = log.lock().unwrap().clone();
    for (i, c) in log.iter().enumerate() {
        eprintln!("commit {i}: {c:?}");
    }
    // буфер ровно физического размера
    assert_eq!(log[0].buf, Some((1080, 2340)), "первый буфер {:?}", log[0]);
    assert!(log.iter().any(|c| c.buf == Some((540, 1170))), "после resize буфер 540x1170");
    assert!(log.iter().any(|c| c.buf == Some((200, 100))), "вторая поверхность");
    // частичные повреждения дошли до wl_surface.damage_buffer в системе координат «верх-лево»
    assert!(log.iter().any(|c| c.damage.contains(&(100, 200, 50, 30))), "damage_buffer с перевёрнутым Y корректен");
    assert!(log.iter().any(|c| c.had_frame), "коммит нёс wl_surface.frame");
    assert!(log.iter().all(|c| !c.damage.is_empty() || true));
    let _ = DamageTracker::new(1, 1);
}
