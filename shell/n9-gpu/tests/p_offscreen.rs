//! Тесты части P: EGL offscreen на llvmpipe. Запуск (видеокарта ПК не используется):
//! LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json cargo test --test p_offscreen
use glow::HasContext;
use n9_gpu::ctx::GpuCtx;
use n9_gpu::present::Offscreen;

#[test]
fn missing_libs_give_err_not_panic() {
    let r = GpuCtx::new_offscreen_with_libs(&["libNoSuchEGL.so.9"], &["libNoSuchGLES.so.9"]);
    assert!(r.is_err());
}

#[test]
fn offscreen_clear_and_read() {
    let gpu = match GpuCtx::new_offscreen() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("EGL недоступен, тест пропущен: {e}");
            return;
        }
    };
    eprintln!("vendor={} renderer={} version={} gles_major={}", gpu.egl_vendor(), gpu.gl_renderer(), gpu.gl_version(), gpu.gles_major());
    assert!(gpu.gl_renderer().to_lowercase().contains("llvmpipe") || std::env::var("N9_ALLOW_HW").is_ok(), "не программный рендер: {}", gpu.gl_renderer());
    let gl = gpu.glow_context();
    let (w, h) = (1080u32, 2340u32);
    let mut off = Offscreen::new(&gpu, w, h).expect("fbo");
    let t = off.begin().unwrap();
    assert_eq!((t.w, t.h), (w, h));
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, t.fbo);
        gl.viewport(0, 0, w as i32, h as i32);
        gl.clear_color(0.0, 0.0, 0.0, 0.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(0, 0, 100, 50); // низ-лево в GL = низ-лево картинки
        gl.clear_color(1.0, 0.0, 0.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.disable(glow::SCISSOR_TEST);
    }
    let px = off.read_rgba().unwrap();
    let at = |x: usize, y: usize| &px[(y * w as usize + x) * 4..][..4];
    // GL-низ -> строки картинки сверху вниз: красный в нижнем левом углу
    assert_eq!(at(10, h as usize - 10), &[255, 0, 0, 255]);
    assert_eq!(at(10, 10), &[0, 0, 0, 0]);
    assert_eq!(at(500, h as usize - 10), &[0, 0, 0, 0]);
    let out = std::env::temp_dir().join("n9gpu_p_dump.png");
    off.save_png(out.to_str().unwrap()).unwrap();
    assert!(std::fs::metadata(&out).unwrap().len() > 50);
}

#[test]
fn two_offscreen_targets_one_context() {
    let Ok(gpu) = GpuCtx::new_offscreen() else { return };
    let gl = gpu.glow_context();
    let mut a = Offscreen::new(&gpu, 64, 64).unwrap();
    let mut b = Offscreen::new(&gpu, 32, 32).unwrap();
    for (o, c) in [(&mut a, 1.0f32), (&mut b, 0.5)] {
        let t = o.begin().unwrap();
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, t.fbo);
            gl.clear_color(c, c, c, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }
    assert_eq!(&a.read_rgba().unwrap()[..4], &[255, 255, 255, 255]);
    let p = b.read_rgba().unwrap();
    assert!((p[0] as i32 - 128).abs() <= 1);
}
