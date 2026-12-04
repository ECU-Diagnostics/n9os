use std::time::Instant;

use smithay::{
    backend::{
        allocator::{Fourcc, dmabuf::Dmabuf},
        egl::{EGLContext, EGLDisplay, native::EGLSurfacelessDisplay},
        renderer::{
            Bind, ExportMem, ImportAll, ImportDma, ImportMem, ImportMemWl, Offscreen, Renderer, Texture,
            damage::OutputDamageTracker,
            gles::{GlesRenderbuffer, GlesRenderer},
            pixman::PixmanRenderer,
        },
    },
    reexports::pixman,
    utils::{Buffer as BufferCoord, Size},
};

use crate::{
    backend,
    output,
    render::{self, FramePixels},
    state::N9State,
};

type PixmanImage = pixman::Image<'static, 'static>;

pub enum HeadlessKind {
    Gles {
        renderer: GlesRenderer,
        buffer: GlesRenderbuffer,
    },
    Pixman {
        renderer: PixmanRenderer,
        buffer: PixmanImage,
    },
}

pub struct HeadlessData {
    kind: HeadlessKind,
    damage: OutputDamageTracker,
    presented: bool,
}

pub fn init(state: &mut N9State) -> Result<HeadlessData, Box<dyn std::error::Error + Send + Sync>> {
    let size = Size::<i32, BufferCoord>::from(output::panel_size());
    let (kind, damage) = match try_gles(size) {
        Ok((mut renderer, buffer)) => {
            tracing::info!("headless renderer: gles surfaceless");
            backend::advertise_buffer_formats(state, &mut renderer);
            (
                HeadlessKind::Gles { renderer, buffer },
                OutputDamageTracker::from_output(&state.output),
            )
        }
        Err(err) => {
            tracing::warn!("surfaceless GLES unavailable ({err}); falling back to pixman");
            let mut renderer = PixmanRenderer::new().map_err(|err| err.to_string())?;
            let buffer = Offscreen::<PixmanImage>::create_buffer(&mut renderer, Fourcc::Abgr8888, size)
                .map_err(|err| err.to_string())?;
            tracing::info!("headless renderer: pixman");
            backend::advertise_buffer_formats(state, &mut renderer);
            (
                HeadlessKind::Pixman { renderer, buffer },
                OutputDamageTracker::from_output(&state.output),
            )
        }
    };
    Ok(HeadlessData {
        kind,
        damage,
        presented: false,
    })
}

impl HeadlessData {
    pub fn render(&mut self, state: &N9State) -> Option<FramePixels> {
        // Без ожидания vblank: `--screenshot` должен получить кадр сразу.
        // Callback один раз шлёт `render::draw_frame`; здесь не дублировать.
        let HeadlessData { kind, damage, presented } = self;
        // Age 0 forces a full clear. Screenshot frames must not reuse a stale buffer.
        let age = if state.screenshot_due || !*presented { 0 } else { 1 };
        let now = Instant::now();
        let result = match kind {
            HeadlessKind::Gles { renderer, buffer } => {
                draw_offscreen(renderer, buffer, age, state, now, damage)
            }
            HeadlessKind::Pixman { renderer, buffer } => {
                draw_offscreen(renderer, buffer, age, state, now, damage)
            }
        };
        match result {
            Ok(frame) => {
                if frame.is_some() {
                    *presented = true;
                }
                frame
            }
            Err(err) => {
                tracing::error!("headless render: {err}");
                None
            }
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match &mut self.kind {
            HeadlessKind::Gles { renderer, .. } => match renderer.import_dmabuf(dmabuf, None) {
                Ok(_) => true,
                Err(err) => {
                    tracing::debug!("dmabuf import rejected: {err}");
                    false
                }
            },
            HeadlessKind::Pixman { renderer, .. } => match renderer.import_dmabuf(dmabuf, None) {
                Ok(_) => true,
                Err(err) => {
                    tracing::debug!("dmabuf import rejected: {err}");
                    false
                }
            },
        }
    }
}

fn try_gles(size: Size<i32, BufferCoord>) -> Result<(GlesRenderer, GlesRenderbuffer), String> {
    // Safety: this thread creates the surfaceless display and is the only user of the context.
    unsafe {
        let display = EGLDisplay::new(EGLSurfacelessDisplay).map_err(|err| err.to_string())?;
        let context = EGLContext::new(&display).map_err(|err| err.to_string())?;
        let mut renderer = GlesRenderer::new(context).map_err(|err| err.to_string())?;
        // Both GlesTexture and GlesRenderbuffer implement Offscreen. Name the target.
        let buffer = Offscreen::<GlesRenderbuffer>::create_buffer(&mut renderer, Fourcc::Abgr8888, size)
            .map_err(|err| err.to_string())?;
        Ok((renderer, buffer))
    }
}

fn draw_offscreen<R, T>(
    renderer: &mut R,
    target: &mut T,
    age: usize,
    state: &N9State,
    now: Instant,
    damage: &mut OutputDamageTracker,
) -> Result<Option<FramePixels>, String>
where
    R: Renderer + Bind<T> + ImportAll + ImportMem + ImportMemWl + ExportMem,
    R::TextureId: Clone + Texture + 'static,
    R::Error: std::error::Error,
{
    let mut framebuffer = renderer.bind(target).map_err(|err| err.to_string())?;
    render::draw_frame(renderer, &mut framebuffer, age, state, now, damage)
}
