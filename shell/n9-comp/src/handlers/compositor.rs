use smithay::{
    backend::renderer::utils::on_commit_buffer_handler,
    reexports::wayland_server::{
        Client,
        protocol::{wl_buffer, wl_surface::WlSurface},
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{self, CompositorHandler, CompositorState, with_states},
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        fractional_scale::{self, FractionalScaleHandler},
        output::OutputHandler,
        shm::{ShmHandler, ShmState},
    },
};

use crate::{backend, state::ClientState, state::N9State};

impl CompositorHandler for N9State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a compositor::CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        // Smithay requires this before any render-state reads.
        on_commit_buffer_handler::<Self>(surface);
        crate::stats::commit();
        // One panel. `enter` sends wl_surface.enter only the first time.
        // Preferred scale is the fractional factor (2.75). Smithay emits the
        // protocol event (×120) only when the stored value changes.
        // buffer_scale and the client viewport are not touched.
        self.output.enter(surface);
        advertise_preferred_scale(self, surface);
        crate::shell::on_commit(self, surface);
        crate::protocols::on_commit(self, surface);
        self.needs_redraw = true;
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        crate::shell::on_destroy(self, surface);
    }
}

impl BufferHandler for N9State {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for N9State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl DmabufHandler for N9State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: smithay::backend::allocator::dmabuf::Dmabuf,
        notifier: ImportNotifier,
    ) {
        if backend::import_dmabuf(self, &dmabuf) {
            let _ = notifier.successful::<N9State>();
        } else {
            notifier.failed();
        }
    }
}

impl OutputHandler for N9State {}

impl FractionalScaleHandler for N9State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        // Clients often wait for preferred_scale before the first commit.
        // The commit path stores the same value; smithay does not resend it.
        advertise_preferred_scale(self, &surface);
    }
}

/// `set_preferred_scale` takes the fractional factor, not 120ths.
fn advertise_preferred_scale(state: &N9State, surface: &WlSurface) {
    let scale = state.output.current_scale().fractional_scale();
    with_states(surface, |states| {
        fractional_scale::with_fractional_scale(states, |fractional| {
            fractional.set_preferred_scale(scale);
        });
    });
}
