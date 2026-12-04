//! Светлая палитра Breeze. Рисование — `pen::Pen` поверх n9_gfx::Canvas.
//! Фон #eff0f1 / #fcfcfc, акцент #3daee9, активная плитка #b3dcf4.
//! Координаты рисования — физические пиксели. `dp(1)` = 2.75 px.
//! Имена констант не менять.
pub const BG: [u8; 4] = [0xef, 0xf0, 0xf1, 255];
pub const SURFACE: [u8; 4] = [0xfc, 0xfc, 0xfc, 255];
pub const TILE: [u8; 4] = [0xd6, 0xdb, 0xdf, 255];
pub const PRIMARY: [u8; 4] = [0x3d, 0xae, 0xe9, 255];
pub const ON_PRIMARY: [u8; 4] = [0xff, 0xff, 0xff, 255];
pub const ACTIVE: [u8; 4] = [0xb3, 0xdc, 0xf4, 255];
pub const ON_ACTIVE: [u8; 4] = [0x23, 0x26, 0x27, 255];
pub const TEXT: [u8; 4] = [0x23, 0x26, 0x27, 255];
pub const TEXT_DIM: [u8; 4] = [0x4d, 0x5c, 0x65, 255];
pub const ERROR: [u8; 4] = [0xda, 0x44, 0x53, 255];

/// Панель по умолчанию — ТОЛЬКО начальные значения до первого кадра и тесты; в работе размер холста берётся из кадра (`Pen::size`).
pub const PHYS_W: f32 = n9_gfx::panel::PANEL_W as f32;
pub const PHYS_H: f32 = n9_gfx::panel::PANEL_H as f32;
pub const SCALE: f32 = n9_gfx::panel::SCALE;

pub fn dp(v: f32) -> f32 {
    v * SCALE
}
