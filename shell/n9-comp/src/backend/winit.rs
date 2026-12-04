use std::time::Instant;

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        renderer::{
            ImportDma,
            damage::OutputDamageTracker,
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::{Mode, Scale},
    reexports::winit::{dpi::LogicalSize, window::WindowAttributes},
    utils::{Physical, Rectangle, Transform},
};

use crate::{
    backend,
    input,
    output::PANEL_SCALE,
    render::{self, FramePixels},
    state::N9State,
};

pub struct WinitData {
    backend: WinitGraphicsBackend<GlesRenderer>,
    damage: OutputDamageTracker,
    presented: bool,
}

pub fn init(state: &mut N9State) -> Result<WinitData, Box<dyn std::error::Error + Send + Sync>> {
    let attributes = WindowAttributes::default()
        .with_surface_size(LogicalSize::new(1280.0, 800.0))
        .with_title("n9-comp")
        .with_visible(true);
    let (mut graphics, events) = winit::init_from_attributes::<GlesRenderer>(attributes)
        .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { err.to_string().into() })?;

    let mode = Mode {
        size: graphics.window_size(),
        refresh: 60_000,
    };
    // Nested window keeps the phone scale. Transform stays Normal (the buffer may look upside-down).
    state.output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Fractional(PANEL_SCALE)),
        Some((0, 0).into()),
    );
    state.output.set_preferred(mode);
    backend::advertise_buffer_formats(state, graphics.renderer());

    state.loop_handle.insert_source(events, |event, _, state| {
        on_winit_event(state, event);
    }).map_err(|err| -> Box<dyn std::error::Error + Send + Sync> {
        format!("winit event source: {err:?}").into()
    })?;

    Ok(WinitData {
        backend: graphics,
        damage: OutputDamageTracker::from_output(&state.output),
        presented: false,
    })
}

impl WinitData {
    pub fn render(&mut self, state: &N9State) -> Option<FramePixels> {
        // Окно не ждёт аппаратный vblank. Callback один раз внутри `draw_frame`.
        let WinitData { backend, damage, presented } = self;
        // Read the age before bind. Screenshot and the first frame redraw the whole window.
        let age = if state.screenshot_due || !*presented {
            0
        } else {
            backend.buffer_age().unwrap_or(0)
        };
        let now = Instant::now();
        let draw_result: Result<Option<FramePixels>, String> = (|| {
            let (renderer, mut framebuffer) = backend.bind().map_err(|err| err.to_string())?;
            render::draw_frame(renderer, &mut framebuffer, age, state, now, damage)
        })();
        match draw_result {
            Ok(Some(pixels)) => {
                let size = backend.window_size();
                let damage = Rectangle::<i32, Physical>::from_size(size);
                if let Err(err) = backend.submit(Some(&[damage])) {
                    tracing::error!("winit submit: {err}");
                    return Some(pixels);
                }
                *presented = true;
                Some(pixels)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::error!("winit render: {err}");
                None
            }
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match self.backend.renderer().import_dmabuf(dmabuf, None) {
            Ok(_) => true,
            Err(err) => {
                tracing::debug!("dmabuf import rejected: {err}");
                false
            }
        }
    }
}

fn on_winit_event(state: &mut N9State, event: WinitEvent) {
    match event {
        WinitEvent::Resized { size, .. } => {
            let mode = Mode {
                size,
                refresh: 60_000,
            };
            state.output.change_current_state(
                Some(mode),
                Some(Transform::Normal),
                Some(Scale::Fractional(PANEL_SCALE)),
                None,
            );
            state.output.set_preferred(mode);
            state.needs_redraw = true;
        }
        WinitEvent::Input(event) => input::process_input_event(state, event),
        WinitEvent::CloseRequested => {
            state.running.store(false, std::sync::atomic::Ordering::SeqCst);
            state.loop_signal.stop();
        }
        WinitEvent::Redraw => state.needs_redraw = true,
        WinitEvent::Focus(_) => {}
    }
}
