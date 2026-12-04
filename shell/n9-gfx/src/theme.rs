//! Палитра Material You (тёмная) и размеры. Всё в dp.

use crate::geom::Color;

pub const BG: Color = Color::hex(0x111318);
pub const SURFACE: Color = Color::hex(0x1b1b1f);
pub const SURFACE_CONTAINER: Color = Color::hex(0x1e2024);
pub const SURFACE_HIGH: Color = Color::hex(0x282a2f);
/// «плитка выкл»
pub const TILE_OFF: Color = Color::hex(0x2b2d31);
pub const SURFACE_HIGHEST: Color = Color::hex(0x33353a);
pub const PRIMARY: Color = Color::hex(0xa8c7fa);
pub const ON_PRIMARY: Color = Color::hex(0x062e6f);
pub const PRIMARY_CONTAINER: Color = Color::hex(0x0842a0);
pub const ON_PRIMARY_CONTAINER: Color = Color::hex(0xd3e3fd);
pub const SECONDARY_CONTAINER: Color = Color::hex(0x394862);
pub const ON_SECONDARY_CONTAINER: Color = Color::hex(0xd8e2ff);
pub const TEXT: Color = Color::hex(0xe3e2e6);
pub const TEXT2: Color = Color::hex(0xc4c6d0);
pub const OUTLINE: Color = Color::hex(0x8e9099);
pub const OUTLINE_VARIANT: Color = Color::hex(0x44474e);
pub const ERROR: Color = Color::hex(0xffb4ab);
pub const ON_ERROR: Color = Color::hex(0x690005);
pub const ERROR_CONTAINER: Color = Color::hex(0x93000a);
pub const SUCCESS: Color = Color::hex(0x8bd9a0);
pub const SCRIM: Color = Color::rgba(0, 0, 0, 120);

// Скругления
pub const R_XS: f32 = 4.0;
pub const R_S: f32 = 8.0;
pub const R_M: f32 = 12.0;
pub const R_L: f32 = 16.0;
pub const R_XL: f32 = 28.0;
pub const R_FULL: f32 = 1000.0;

// Отступы
pub const SP_XS: f32 = 4.0;
pub const SP_S: f32 = 8.0;
pub const SP_M: f32 = 12.0;
pub const SP_L: f32 = 16.0;
pub const SP_XL: f32 = 24.0;

// Шрифты (dp)
pub const FS_CAPTION: f32 = 12.0;
pub const FS_BODY: f32 = 14.0;
pub const FS_BODY_L: f32 = 16.0;
pub const FS_TITLE: f32 = 22.0;
pub const FS_HEADLINE: f32 = 28.0;
pub const FS_DISPLAY: f32 = 57.0;

// Размеры элементов
pub const TOUCH: f32 = 48.0;
pub const BUTTON_H: f32 = 40.0;
pub const TOPBAR_H: f32 = 64.0;
pub const TABS_H: f32 = 80.0;
pub const LIST_H1: f32 = 56.0;
pub const LIST_H2: f32 = 72.0;
pub const FIELD_H: f32 = 56.0;

// Анимации
pub const ANIM_MS: u64 = 200;
pub const LONG_PRESS_MS: u64 = 400;
pub const TOUCH_SLOP: f32 = 8.0;
