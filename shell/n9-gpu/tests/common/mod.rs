//! Минимальный офлайн-контекст для тестов: EGL surfaceless + GLES3 + FBO. Только программный рендер (llvmpipe).
#![allow(dead_code)]
use glow::HasContext;
use khronos_egl as egl;
use n9_gpu::{GlRef, Target};
use std::rc::Rc;

pub struct TestCtx {
    pub gl: GlRef,
    _egl: egl::DynamicInstance<egl::EGL1_4>,
}

pub fn ctx() -> TestCtx {
    // принудительно программный путь: видеокарта ПК не используется
    std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
    std::env::set_var("GALLIUM_DRIVER", "llvmpipe");
    std::env::set_var("EGL_PLATFORM", "surfaceless");
    // GLVND иначе выберет NVIDIA: принудительно только mesa
    std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", "/usr/share/glvnd/egl_vendor.d/50_mesa.json");
    let inst = unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required().expect("libEGL") };
    let dpy = unsafe { inst.get_display(egl::DEFAULT_DISPLAY) }.expect("display");
    inst.initialize(dpy).expect("eglInitialize");
    let attribs = [egl::SURFACE_TYPE, egl::PBUFFER_BIT, egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT, egl::NONE];
    let cfg = inst.choose_first_config(dpy, &attribs).expect("choose").expect("config");
    inst.bind_api(egl::OPENGL_ES_API).expect("bind_api");
    let c = inst.create_context(dpy, cfg, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE]).expect("context");
    inst.make_current(dpy, None, None, Some(c)).expect("make_current");
    let gl = unsafe { glow::Context::from_loader_function(|s| inst.get_proc_address(s).map(|p| p as *const _).unwrap_or(std::ptr::null())) };
    let r = unsafe { gl.get_parameter_string(glow::RENDERER) };
    eprintln!("GL_RENDERER = {r}");
    assert!(r.to_lowercase().contains("llvmpipe") || r.to_lowercase().contains("softpipe"), "ожидался программный рендер, а не {r}");
    TestCtx { gl: Rc::new(gl), _egl: inst }
}

pub fn fbo(gl: &glow::Context, w: u32, h: u32) -> Target {
    unsafe {
        let t = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w as i32, h as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
        let f = gl.create_framebuffer().unwrap();
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
        assert_eq!(gl.check_framebuffer_status(glow::FRAMEBUFFER), glow::FRAMEBUFFER_COMPLETE);
        Target { fbo: Some(f), w, h }
    }
}
