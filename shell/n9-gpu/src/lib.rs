//! n9-gpu: рисование видеокартой (GLES 3.0 через glow). Контракт -- в `api`.
pub mod api;
pub mod atlas;
pub mod batch;
pub mod ctx;
pub mod glyph_raster;
pub mod gpu;
pub mod icon_load;
pub mod present;
pub mod shaders;
pub mod text_layout;
pub mod textures;

pub use api::*;
