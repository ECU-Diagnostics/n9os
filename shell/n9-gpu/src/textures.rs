//! Простое хранилище текстур по ключам: для тестов и как запасной вариант до атласа (агент T).
use crate::api::*;
use glow::HasContext;
use std::collections::HashMap;

pub struct SimpleTextures {
    map: HashMap<TexKey, TexBinding>,
}

impl SimpleTextures {
    pub fn new() -> Self {
        SimpleTextures { map: HashMap::new() }
    }

    /// Загрузить текстуру. R8: w*h байт; Rgba8Premul: w*h*4 байт (премультиплицированные). Первая строка -- верх.
    pub fn upload(&mut self, gl: &glow::Context, key: TexKey, fmt: TexFormat, w: u32, h: u32, data: &[u8]) -> Result<(), String> {
        let (internal, format) = match fmt {
            TexFormat::R8 => (glow::R8, glow::RED),
            TexFormat::Rgba8Premul => (glow::RGBA8, glow::RGBA),
        };
        unsafe {
            let t = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, w as i32, h as i32, 0, format, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            if let Some(old) = self.map.insert(key, TexBinding { tex: t, format: fmt, w, h }) {
                gl.delete_texture(old.tex);
            }
        }
        Ok(())
    }
}
impl Default for SimpleTextures {
    fn default() -> Self {
        Self::new()
    }
}

impl TextureSource for SimpleTextures {
    fn bind(&mut self, _gl: &glow::Context, key: TexKey) -> Option<TexBinding> {
        self.map.get(&key).copied()
    }
}
