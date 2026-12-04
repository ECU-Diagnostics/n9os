//! ext-foreign-toplevel-list-v1 and ext-foreign-toplevel-image-capture-source-v1.
//!
//! Protocol plumbing comes from smithay. This module mirrors the mapped xdg toplevels
//! into the list (one handle per window, stable identifier) and remembers which
//! `WlSurface` each handle stands for, so `image_copy` can capture one window.

use smithay::{
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::{
        foreign_toplevel_list::{
            ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
            ForeignToplevelWeakHandle,
        },
        image_capture_source::{
            ImageCaptureSource, ImageCaptureSourceHandler, ToplevelCaptureSourceHandler,
            ToplevelCaptureSourceState,
        },
    },
};
use smithay::reexports::wayland_server::{DisplayHandle, Resource};

use crate::{shell::FtmWindow, state::N9State};

struct Rec {
    surface: WlSurface,
    handle: ForeignToplevelHandle,
}

pub struct ExtToplevels {
    list: ForeignToplevelListState,
    _capture: ToplevelCaptureSourceState,
    recs: Vec<Rec>,
}

impl ExtToplevels {
    pub fn new(dh: &DisplayHandle) -> Self {
        Self {
            list: ForeignToplevelListState::new::<N9State>(dh),
            _capture: ToplevelCaptureSourceState::new::<N9State>(dh),
            recs: Vec::new(),
        }
    }
}

impl ForeignToplevelListHandler for N9State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.protocols_extra.ext.list
    }
}

impl ImageCaptureSourceHandler for N9State {}

impl ToplevelCaptureSourceHandler for N9State {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.protocols_extra.ext._capture
    }

    fn toplevel_source_created(&mut self, source: ImageCaptureSource, toplevel: ForeignToplevelHandle) {
        source
            .user_data()
            .insert_if_missing(|| toplevel.downgrade());
    }
}

/// Mirror `windows` into the list. Cheap when nothing changed.
pub(super) fn sync(state: &mut N9State, windows: &[FtmWindow]) {
    let ExtToplevels { list, recs, .. } = &mut state.protocols_extra.ext;
    recs.retain(|rec| {
        let keep = rec.surface.is_alive() && windows.iter().any(|win| win.surface == rec.surface);
        if !keep {
            list.remove_toplevel(&rec.handle);
        }
        keep
    });
    for win in windows {
        if let Some(rec) = recs.iter().find(|rec| rec.surface == win.surface) {
            let mut changed = false;
            if rec.handle.title() != win.title {
                rec.handle.send_title(&win.title);
                changed = true;
            }
            if rec.handle.app_id() != win.app_id {
                rec.handle.send_app_id(&win.app_id);
                changed = true;
            }
            if changed {
                rec.handle.send_done();
            }
        } else {
            let handle = list.new_toplevel::<N9State>(win.title.clone(), win.app_id.clone());
            recs.push(Rec {
                surface: win.surface.clone(),
                handle,
            });
        }
    }
}

/// The window a capture source (made from a list handle) points at.
pub(super) fn surface_of_source(state: &N9State, source: &ImageCaptureSource) -> Option<Option<WlSurface>> {
    let weak = source.user_data().get::<ForeignToplevelWeakHandle>()?;
    let Some(handle) = weak.upgrade() else {
        return Some(None);
    };
    if handle.is_closed() {
        return Some(None);
    }
    Some(
        state
            .protocols_extra
            .ext
            .recs
            .iter()
            .find(|rec| rec.handle.matches(&handle))
            .map(|rec| rec.surface.clone()),
    )
}
