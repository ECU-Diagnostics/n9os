//! n9-gfx — общий быстрый UI-каркас N9OS (tiny-skia + fontdue + sctk).
//! Модули: canvas (рисование), text, icons, theme, app (цикл и Wayland), gesture, event, widgets, dump.

pub mod app;
pub mod canvas;
pub mod dump;
pub mod event;
pub mod geom;
pub mod gesture;
pub(crate) mod gpubk;
pub mod panel;
pub mod present;
pub mod icons;
mod raster;
pub mod text;
pub mod theme;
pub mod widgets;
mod wl;

pub use app::{run, App, Config, Ctx, Waker};
pub use canvas::{Canvas, Gfx, TextStyle};
pub use event::{keys, Event};
pub use geom::{Color, Rect};
pub use gesture::{Fling, Gesture, Scroll};
pub use text::{Align, Weight};
