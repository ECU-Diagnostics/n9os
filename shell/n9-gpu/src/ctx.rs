//! EGL-контекст N9OS: динамическая загрузка libEGL/libGLESv2/libwayland-egl (бинарь стартует и без GPU),
//! один контекст на процесс, много поверхностей. Любая ошибка -- `Err(GpuError)`: вызывающий уходит на wl_shm.
//!
//! Все сырые указатели Wayland (`wl_display*`, `wl_surface*`) передаёт вызывающий:
//! `conn.backend().display_ptr()` и `surface.id().as_ptr()` (wayland-backend, feature `client_system`).

use libloading::Library;
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CStr, CString};
use std::fmt;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct GpuError(pub String);
impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "n9-gpu: {}", self.0)
    }
}
impl std::error::Error for GpuError {}
pub type Result<T> = std::result::Result<T, GpuError>;

pub(crate) fn err<T>(s: impl Into<String>) -> Result<T> {
    Err(GpuError(s.into()))
}

// ---------- типы и константы EGL ----------
pub type EGLDisplay = *mut c_void;
pub type EGLConfig = *mut c_void;
pub type EGLContext = *mut c_void;
pub type EGLSurface = *mut c_void;
type EGLint = i32;
type EGLBoolean = u32;
const EGL_NO_SURFACE: EGLSurface = std::ptr::null_mut();
const EGL_NO_CONTEXT: EGLContext = std::ptr::null_mut();

const EGL_ALPHA_SIZE: EGLint = 0x3021;
const EGL_BLUE_SIZE: EGLint = 0x3022;
const EGL_GREEN_SIZE: EGLint = 0x3023;
const EGL_RED_SIZE: EGLint = 0x3024;
const EGL_NONE: EGLint = 0x3038;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_PBUFFER_BIT: EGLint = 0x0001;
const EGL_WINDOW_BIT: EGLint = 0x0004;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_OPENGL_ES2_BIT: EGLint = 0x0004;
const EGL_OPENGL_ES3_BIT: EGLint = 0x0040;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const EGL_CONTEXT_MAJOR_VERSION: EGLint = 0x3098;
const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
const EGL_WIDTH: EGLint = 0x3057;
const EGL_HEIGHT: EGLint = 0x3056;
const EGL_EXTENSIONS: EGLint = 0x3055;
const EGL_VENDOR: EGLint = 0x3053;
pub(crate) const EGL_BUFFER_AGE_EXT: EGLint = 0x313D;
const EGL_PLATFORM_WAYLAND_KHR: u32 = 0x31D8;
const EGL_PLATFORM_SURFACELESS_MESA: u32 = 0x31DD;

type FnGetError = unsafe extern "C" fn() -> EGLint;
type FnGetProc = unsafe extern "C" fn(*const c_char) -> *const c_void;
type FnGetDisplay = unsafe extern "C" fn(*mut c_void) -> EGLDisplay;
type FnGetPlatformDisplay = unsafe extern "C" fn(u32, *mut c_void, *const EGLint) -> EGLDisplay;
type FnInit = unsafe extern "C" fn(EGLDisplay, *mut EGLint, *mut EGLint) -> EGLBoolean;
type FnTerminate = unsafe extern "C" fn(EGLDisplay) -> EGLBoolean;
type FnBindApi = unsafe extern "C" fn(u32) -> EGLBoolean;
type FnChoose = unsafe extern "C" fn(EGLDisplay, *const EGLint, *mut EGLConfig, EGLint, *mut EGLint) -> EGLBoolean;
type FnCfgAttrib = unsafe extern "C" fn(EGLDisplay, EGLConfig, EGLint, *mut EGLint) -> EGLBoolean;
type FnCreateCtx = unsafe extern "C" fn(EGLDisplay, EGLConfig, EGLContext, *const EGLint) -> EGLContext;
type FnDestroyCtx = unsafe extern "C" fn(EGLDisplay, EGLContext) -> EGLBoolean;
type FnCreateWin = unsafe extern "C" fn(EGLDisplay, EGLConfig, *mut c_void, *const EGLint) -> EGLSurface;
type FnCreatePbuf = unsafe extern "C" fn(EGLDisplay, EGLConfig, *const EGLint) -> EGLSurface;
type FnDestroySurf = unsafe extern "C" fn(EGLDisplay, EGLSurface) -> EGLBoolean;
type FnMakeCurrent = unsafe extern "C" fn(EGLDisplay, EGLSurface, EGLSurface, EGLContext) -> EGLBoolean;
type FnSwap = unsafe extern "C" fn(EGLDisplay, EGLSurface) -> EGLBoolean;
type FnSwapDamage = unsafe extern "C" fn(EGLDisplay, EGLSurface, *const EGLint, EGLint) -> EGLBoolean;
type FnSwapInterval = unsafe extern "C" fn(EGLDisplay, EGLint) -> EGLBoolean;
type FnQueryStr = unsafe extern "C" fn(EGLDisplay, EGLint) -> *const c_char;
type FnQuerySurf = unsafe extern "C" fn(EGLDisplay, EGLSurface, EGLint, *mut EGLint) -> EGLBoolean;

// ---------- минимальный набор GLES (для offscreen и проверок) ----------
pub(crate) const GL_FRAMEBUFFER: u32 = 0x8D40;
pub(crate) const GL_RENDERBUFFER: u32 = 0x8D41;
pub(crate) const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
pub(crate) const GL_RGBA8: u32 = 0x8058;
pub(crate) const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
pub(crate) const GL_RGBA: u32 = 0x1908;
pub(crate) const GL_UNSIGNED_BYTE: u32 = 0x1401;
pub(crate) const GL_RENDERER: u32 = 0x1F01;
pub(crate) const GL_VERSION: u32 = 0x1F02;

pub(crate) struct GlFns {
    pub get_error: unsafe extern "C" fn() -> u32,
    pub get_string: unsafe extern "C" fn(u32) -> *const u8,
    pub gen_fbo: unsafe extern "C" fn(i32, *mut u32),
    pub del_fbo: unsafe extern "C" fn(i32, *const u32),
    pub bind_fbo: unsafe extern "C" fn(u32, u32),
    pub gen_rbo: unsafe extern "C" fn(i32, *mut u32),
    pub del_rbo: unsafe extern "C" fn(i32, *const u32),
    pub bind_rbo: unsafe extern "C" fn(u32, u32),
    pub rbo_storage: unsafe extern "C" fn(u32, u32, i32, i32),
    pub fbo_rbo: unsafe extern "C" fn(u32, u32, u32, u32),
    pub check_fbo: unsafe extern "C" fn(u32) -> u32,
    pub read_pixels: unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
    pub finish: unsafe extern "C" fn(),
}

pub(crate) struct Fns {
    _egl_lib: Library,
    gles_lib: Library,
    get_error: FnGetError,
    get_proc: FnGetProc,
    get_display: FnGetDisplay,
    get_platform_display: Option<FnGetPlatformDisplay>,
    initialize: FnInit,
    terminate: FnTerminate,
    bind_api: FnBindApi,
    choose: FnChoose,
    cfg_attrib: FnCfgAttrib,
    create_ctx: FnCreateCtx,
    destroy_ctx: FnDestroyCtx,
    create_win: FnCreateWin,
    create_pbuf: FnCreatePbuf,
    destroy_surf: FnDestroySurf,
    make_current: FnMakeCurrent,
    swap: FnSwap,
    swap_interval: FnSwapInterval,
    query_str: FnQueryStr,
    query_surf: FnQuerySurf,
}

unsafe fn sym<T: Copy>(lib: &Library, name: &str) -> Result<T> {
    let c = CString::new(name).unwrap();
    match lib.get::<T>(c.as_bytes_with_nul()) {
        Ok(s) => Ok(*s),
        Err(e) => err(format!("нет символа {name}: {e}")),
    }
}

fn open_first(names: &[&str]) -> Result<Library> {
    let mut last = String::new();
    for n in names {
        match unsafe { Library::new(*n) } {
            Ok(l) => return Ok(l),
            Err(e) => last = format!("{n}: {e}"),
        }
    }
    err(format!("не загрузилась библиотека ({last})"))
}

impl Fns {
    fn load(egl_names: &[&str], gles_names: &[&str]) -> Result<Fns> {
        let egl = open_first(egl_names)?;
        let gles = open_first(gles_names)?;
        unsafe {
            Ok(Fns {
                get_error: sym(&egl, "eglGetError")?,
                get_proc: sym(&egl, "eglGetProcAddress")?,
                get_display: sym(&egl, "eglGetDisplay")?,
                get_platform_display: sym::<FnGetPlatformDisplay>(&egl, "eglGetPlatformDisplay").ok(),
                initialize: sym(&egl, "eglInitialize")?,
                terminate: sym(&egl, "eglTerminate")?,
                bind_api: sym(&egl, "eglBindAPI")?,
                choose: sym(&egl, "eglChooseConfig")?,
                cfg_attrib: sym(&egl, "eglGetConfigAttrib")?,
                create_ctx: sym(&egl, "eglCreateContext")?,
                destroy_ctx: sym(&egl, "eglDestroyContext")?,
                create_win: sym(&egl, "eglCreateWindowSurface")?,
                create_pbuf: sym(&egl, "eglCreatePbufferSurface")?,
                destroy_surf: sym(&egl, "eglDestroySurface")?,
                make_current: sym(&egl, "eglMakeCurrent")?,
                swap: sym(&egl, "eglSwapBuffers")?,
                swap_interval: sym(&egl, "eglSwapInterval")?,
                query_str: sym(&egl, "eglQueryString")?,
                query_surf: sym(&egl, "eglQuerySurface")?,
                _egl_lib: egl,
                gles_lib: gles,
            })
        }
    }
}

pub(crate) fn gl_fns(f: &Fns) -> Result<GlFns> {
    let l = &f.gles_lib;
    unsafe {
        Ok(GlFns {
            get_error: sym(l, "glGetError")?,
            get_string: sym(l, "glGetString")?,
            gen_fbo: sym(l, "glGenFramebuffers")?,
            del_fbo: sym(l, "glDeleteFramebuffers")?,
            bind_fbo: sym(l, "glBindFramebuffer")?,
            gen_rbo: sym(l, "glGenRenderbuffers")?,
            del_rbo: sym(l, "glDeleteRenderbuffers")?,
            bind_rbo: sym(l, "glBindRenderbuffer")?,
            rbo_storage: sym(l, "glRenderbufferStorage")?,
            fbo_rbo: sym(l, "glFramebufferRenderbuffer")?,
            check_fbo: sym(l, "glCheckFramebufferStatus")?,
            read_pixels: sym(l, "glReadPixels")?,
            finish: sym(l, "glFinish")?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Wayland,
    Surfaceless,
    /// eglGetDisplay(EGL_DEFAULT_DISPLAY) -- запасной путь для offscreen.
    Default,
}

pub(crate) struct Inner {
    pub(crate) f: Fns,
    pub(crate) gl: GlFns,
    pub(crate) dpy: EGLDisplay,
    cfg: EGLConfig,
    ctx: EGLContext,
    /// EGL_NO_SURFACE, если есть surfaceless_context, иначе pbuffer 1x1.
    dummy: EGLSurface,
    pub(crate) exts: String,
    pub(crate) platform: Platform,
    pub(crate) gles_major: i32,
    /// Какая поверхность сейчас привязана (адрес; 0 = dummy).
    current: Cell<usize>,
    pub(crate) wl_egl: RefCell<Option<WlEgl>>,
}

/// Функции libwayland-egl (грузятся лениво, только если реально есть Wayland).
pub(crate) struct WlEgl {
    _lib: Library,
    pub create: unsafe extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
    pub destroy: unsafe extern "C" fn(*mut c_void),
    pub resize: unsafe extern "C" fn(*mut c_void, i32, i32, i32, i32),
}

/// Контекст GPU процесса. Дёшево клонируется (Rc); все `WinSurface`/`Offscreen` держат его живым.
#[derive(Clone)]
pub struct GpuCtx(pub(crate) Rc<Inner>);

const EGL_LIBS: &[&str] = &["libEGL.so.1", "libEGL.so"];
const GLES_LIBS: &[&str] = &["libGLESv2.so.2", "libGLESv2.so"];

fn has_ext(list: &str, name: &str) -> bool {
    list.split_ascii_whitespace().any(|e| e == name)
}

impl GpuCtx {
    /// EGL на wl_display (EGL_KHR_platform_wayland). `wl_display` -- сырой `struct wl_display*`.
    pub fn new_wayland(wl_display: *mut c_void) -> Result<GpuCtx> {
        if wl_display.is_null() {
            return err("wl_display = NULL");
        }
        Self::create(Platform::Wayland, wl_display, EGL_LIBS, GLES_LIBS)
    }

    /// Без окон: surfaceless (Mesa), иначе pbuffer. Для тестов, N9_DUMP и llvmpipe.
    pub fn new_offscreen() -> Result<GpuCtx> {
        match Self::create(Platform::Surfaceless, std::ptr::null_mut(), EGL_LIBS, GLES_LIBS) {
            Ok(c) => Ok(c),
            Err(e1) => Self::create(Platform::Default, std::ptr::null_mut(), EGL_LIBS, GLES_LIBS)
                .map_err(|e2| GpuError(format!("{e1}; {e2}"))),
        }
    }

    /// Для тестов отката: свои имена библиотек.
    pub fn new_offscreen_with_libs(egl: &[&str], gles: &[&str]) -> Result<GpuCtx> {
        Self::create(Platform::Surfaceless, std::ptr::null_mut(), egl, gles)
    }

    fn create(platform: Platform, wl_display: *mut c_void, egl_names: &[&str], gles_names: &[&str]) -> Result<GpuCtx> {
        let f = Fns::load(egl_names, gles_names)?;
        let gl = gl_fns(&f)?;
        unsafe {
            // дисплей
            let gp = |n: &str| -> *const c_void {
                let c = CString::new(n).unwrap();
                (f.get_proc)(c.as_ptr())
            };
            let native = match platform {
                Platform::Wayland => EGL_PLATFORM_WAYLAND_KHR,
                _ => EGL_PLATFORM_SURFACELESS_MESA,
            };
            let dpy = if platform == Platform::Default {
                (f.get_display)(std::ptr::null_mut())
            } else if let Some(gpd) = f.get_platform_display {
                gpd(native, wl_display, std::ptr::null())
            } else {
                let p = gp("eglGetPlatformDisplayEXT");
                if p.is_null() {
                    return err("нет eglGetPlatformDisplay(EXT)");
                }
                let gpd: FnGetPlatformDisplay = std::mem::transmute(p);
                gpd(native, wl_display, std::ptr::null())
            };
            if dpy.is_null() {
                return err(format!("eglGetPlatformDisplay({platform:?}) -> NO_DISPLAY (egl 0x{:x})", (f.get_error)()));
            }
            let (mut maj, mut min) = (0, 0);
            if (f.initialize)(dpy, &mut maj, &mut min) == 0 {
                return err(format!("eglInitialize: 0x{:x}", (f.get_error)()));
            }
            // после этой точки при ошибке нужен terminate
            let fail = |m: String| -> Result<GpuCtx> {
                (f.terminate)(dpy);
                err(m)
            };
            let exts = {
                let p = (f.query_str)(dpy, EGL_EXTENSIONS);
                if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
            };
            if (f.bind_api)(EGL_OPENGL_ES_API) == 0 {
                return fail(format!("eglBindAPI(GLES): 0x{:x}", (f.get_error)()));
            }
            let surfaceless = has_ext(&exts, "EGL_KHR_surfaceless_context");
            let surf_bits = if platform == Platform::Wayland { EGL_WINDOW_BIT } else { EGL_PBUFFER_BIT };

            // конфиг RGBA8888 с альфой (layer-shell: прозрачность), ES3 затем ES2
            let mut chosen: Option<(EGLConfig, i32)> = None;
            for (rt, major) in [(EGL_OPENGL_ES3_BIT, 3), (EGL_OPENGL_ES2_BIT, 2)] {
                let attrs = [
                    EGL_SURFACE_TYPE, surf_bits,
                    EGL_RENDERABLE_TYPE, rt,
                    EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
                    EGL_NONE,
                ];
                let mut cfgs = [std::ptr::null_mut(); 64];
                let mut n = 0;
                if (f.choose)(dpy, attrs.as_ptr(), cfgs.as_mut_ptr(), 64, &mut n) == 0 || n == 0 {
                    continue;
                }
                for &c in &cfgs[..n as usize] {
                    let q = |a| {
                        let mut v = 0;
                        (f.cfg_attrib)(dpy, c, a, &mut v);
                        v
                    };
                    if q(EGL_RED_SIZE) == 8 && q(EGL_GREEN_SIZE) == 8 && q(EGL_BLUE_SIZE) == 8 && q(EGL_ALPHA_SIZE) == 8 {
                        chosen = Some((c, major));
                        break;
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }
            let Some((cfg, major)) = chosen else {
                return fail("нет EGL-конфига RGBA8888".into());
            };

            let mut ctx = EGL_NO_CONTEXT;
            let mut got = 0;
            for m in (2..=major).rev() {
                let a = [if m >= 3 { EGL_CONTEXT_MAJOR_VERSION } else { EGL_CONTEXT_CLIENT_VERSION }, m, EGL_NONE];
                ctx = (f.create_ctx)(dpy, cfg, EGL_NO_CONTEXT, a.as_ptr());
                if !ctx.is_null() {
                    got = m;
                    break;
                }
            }
            if ctx.is_null() {
                return fail(format!("eglCreateContext: 0x{:x}", (f.get_error)()));
            }
            let mut dummy = EGL_NO_SURFACE;
            if !surfaceless {
                let a = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
                // у wayland-конфига нет PBUFFER_BIT -- без surfaceless_context контекст не привязать
                dummy = (f.create_pbuf)(dpy, cfg, a.as_ptr());
                if dummy.is_null() {
                    (f.destroy_ctx)(dpy, ctx);
                    return fail("нет ни EGL_KHR_surfaceless_context, ни pbuffer".into());
                }
            }
            if (f.make_current)(dpy, dummy, dummy, ctx) == 0 {
                let e = (f.get_error)();
                (f.destroy_ctx)(dpy, ctx);
                return fail(format!("eglMakeCurrent: 0x{e:x}"));
            }
            Ok(GpuCtx(Rc::new(Inner {
                f,
                gl,
                dpy,
                cfg,
                ctx,
                dummy,
                exts,
                platform,
                gles_major: got,
                current: Cell::new(0),
                wl_egl: RefCell::new(None),
            })))
        }
    }

    pub fn gles_major(&self) -> i32 {
        self.0.gles_major
    }
    pub fn platform(&self) -> Platform {
        self.0.platform
    }
    pub fn has_display_ext(&self, name: &str) -> bool {
        has_ext(&self.0.exts, name)
    }
    pub fn egl_vendor(&self) -> String {
        unsafe {
            let p = (self.0.f.query_str)(self.0.dpy, EGL_VENDOR);
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
        }
    }
    /// Строка GL_RENDERER (контекст должен быть привязан -- он привязан всегда, кроме момента смены поверхности).
    pub fn gl_renderer(&self) -> String {
        self.gl_string(GL_RENDERER)
    }
    pub fn gl_version(&self) -> String {
        self.gl_string(GL_VERSION)
    }
    fn gl_string(&self, n: u32) -> String {
        unsafe {
            let p = (self.0.gl.get_string)(n);
            if p.is_null() { String::new() } else { CStr::from_ptr(p as *const c_char).to_string_lossy().into_owned() }
        }
    }

    /// Адрес функции GL для glow (`glow::Context::from_loader_function_cstr`).
    pub fn proc_address(&self, name: &CStr) -> *const c_void {
        unsafe {
            let p = (self.0.f.get_proc)(name.as_ptr());
            if !p.is_null() {
                return p;
            }
            match self.0.f.gles_lib.get::<*const c_void>(name.to_bytes_with_nul()) {
                Ok(s) => *s,
                Err(_) => std::ptr::null(),
            }
        }
    }

    /// Готовый `glow::Context` (один на процесс; кладётся в `GlRef = Rc<glow::Context>`).
    pub fn glow_context(&self) -> Rc<glow::Context> {
        let me = self.clone();
        Rc::new(unsafe { glow::Context::from_loader_function_cstr(move |n| me.proc_address(n)) })
    }

    /// Последняя ошибка EGL (для сообщений).
    pub fn egl_error(&self) -> i32 {
        unsafe { (self.0.f.get_error)() }
    }

    /// Привязать поверхность (draw=read). Повторный вызов с той же поверхностью -- без системного вызова.
    pub(crate) fn bind_surface(&self, s: EGLSurface) -> Result<()> {
        let i = &self.0;
        if i.current.get() == s as usize && !s.is_null() {
            return Ok(());
        }
        unsafe {
            if (i.f.make_current)(i.dpy, s, s, i.ctx) == 0 {
                i.current.set(usize::MAX);
                return err(format!("eglMakeCurrent(surface): 0x{:x}", (i.f.get_error)()));
            }
        }
        i.current.set(s as usize);
        Ok(())
    }

    /// Привязать «пустую» поверхность (для offscreen/FBO и перед уничтожением окна).
    pub fn bind_none(&self) -> Result<()> {
        self.bind_surface(self.0.dummy)?;
        // dummy может быть NO_SURFACE (=0): значит «ничего не привязано» -- сбросим метку, чтобы следующий bind не пропустился
        Ok(())
    }

    pub(crate) fn current_is(&self, s: EGLSurface) -> bool {
        self.0.current.get() == s as usize
    }
    pub(crate) fn forget_current_if(&self, s: EGLSurface) {
        if self.current_is(s) {
            let _ = self.bind_none();
        }
    }

    pub(crate) fn wl_egl_fns(&self) -> Result<std::cell::Ref<'_, WlEgl>> {
        if self.0.wl_egl.borrow().is_none() {
            let lib = open_first(&["libwayland-egl.so.1", "libwayland-egl.so"])?;
            unsafe {
                let w = WlEgl {
                    create: sym(&lib, "wl_egl_window_create")?,
                    destroy: sym(&lib, "wl_egl_window_destroy")?,
                    resize: sym(&lib, "wl_egl_window_resize")?,
                    _lib: lib,
                };
                *self.0.wl_egl.borrow_mut() = Some(w);
            }
        }
        Ok(std::cell::Ref::map(self.0.wl_egl.borrow(), |o| o.as_ref().unwrap()))
    }

    // ---- тонкие обёртки над EGL для present.rs ----
    pub(crate) unsafe fn create_window_surface(&self, native_win: *mut c_void) -> EGLSurface {
        (self.0.f.create_win)(self.0.dpy, self.0.cfg, native_win, [EGL_NONE].as_ptr())
    }
    pub(crate) unsafe fn destroy_surface(&self, s: EGLSurface) {
        (self.0.f.destroy_surf)(self.0.dpy, s);
    }
    pub(crate) unsafe fn swap_interval(&self, n: i32) -> bool {
        (self.0.f.swap_interval)(self.0.dpy, n) != 0
    }
    pub(crate) unsafe fn swap(&self, s: EGLSurface) -> bool {
        (self.0.f.swap)(self.0.dpy, s) != 0
    }
    pub(crate) unsafe fn query_surface(&self, s: EGLSurface, attr: i32) -> Option<i32> {
        let mut v = 0;
        if (self.0.f.query_surf)(self.0.dpy, s, attr, &mut v) != 0 { Some(v) } else { None }
    }
    pub(crate) unsafe fn swap_with_damage_fn(&self) -> Option<FnSwapDamage> {
        for n in ["eglSwapBuffersWithDamageKHR", "eglSwapBuffersWithDamageEXT"] {
            let c = CString::new(n).unwrap();
            let p = (self.0.f.get_proc)(c.as_ptr());
            if !p.is_null() {
                return Some(std::mem::transmute::<*const c_void, FnSwapDamage>(p));
            }
        }
        None
    }
}

pub(crate) type SwapDamageFn = FnSwapDamage;

impl Drop for Inner {
    fn drop(&mut self) {
        unsafe {
            (self.f.make_current)(self.dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            (self.f.destroy_ctx)(self.dpy, self.ctx);
            if !self.dummy.is_null() {
                (self.f.destroy_surf)(self.dpy, self.dummy);
            }
            (self.f.terminate)(self.dpy);
        }
    }
}
