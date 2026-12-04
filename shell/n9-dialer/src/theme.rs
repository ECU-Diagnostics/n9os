//! Светлая палитра Breeze (Plasma Mobile) и значки Material Icons Round.
//! Фон #eff0f1 / #fcfcfc, акцент #3daee9, активная плитка #b3dcf4.
//! Кодовые точки — из n9-shell/assets/MaterialIconsRound-Regular.codepoints (Apache-2.0).
//! Имена констант не менять: экраны берут цвета только отсюда.

/// Размеры панели по умолчанию — ТОЛЬКО для кадров/тестов без Wayland (в живой работе размер из configure/wl_output).
pub const PHYS_W: u32 = n9_gfx::panel::PANEL_W;
pub const PHYS_H: u32 = n9_gfx::panel::PANEL_H;
pub const SCALE: f32 = n9_gfx::panel::SCALE;

pub const BG: [u8; 3] = [0xef, 0xf0, 0xf1];
pub const SURFACE: [u8; 3] = [0xfc, 0xfc, 0xfc];
pub const TILE: [u8; 3] = [0xd6, 0xdb, 0xdf];
pub const PRIMARY: [u8; 3] = [0x3d, 0xae, 0xe9];
pub const ON_PRIMARY: [u8; 3] = [0xff, 0xff, 0xff];
pub const ACTIVE: [u8; 3] = [0xb3, 0xdc, 0xf4];
pub const ON_ACTIVE: [u8; 3] = [0x23, 0x26, 0x27];
pub const TEXT: [u8; 3] = [0x23, 0x26, 0x27];
pub const TEXT2: [u8; 3] = [0x4d, 0x5c, 0x65];
pub const ERROR: [u8; 3] = [0xda, 0x44, 0x53];
pub const ON_ERROR: [u8; 3] = [0xff, 0xff, 0xff];
pub const ANSWER: [u8; 3] = [0x27, 0xae, 0x60];
pub const ON_ANSWER: [u8; 3] = [0xff, 0xff, 0xff];
/// Имя пропущенного на #eff0f1. #da4453 на 16 dp даёт около 3.7:1, #c0392b — около 4.8:1.
pub const MISSED: [u8; 3] = [0xc0, 0x39, 0x2b];

pub mod icon {
    pub const CALL: char = '\u{e0b0}';
    pub const CALL_END: char = '\u{e0b1}';
    pub const MIC: char = '\u{e029}';
    pub const MIC_OFF: char = '\u{e02b}';
    pub const SPEAKER: char = '\u{e0d2}'; // speaker_phone
    pub const VOLUME_OFF: char = '\u{e04f}';
    pub const PAUSE: char = '\u{e034}';
    pub const PLAY: char = '\u{e037}';
    pub const BACKSPACE: char = '\u{e14a}';
    pub const DIALPAD: char = '\u{e0bc}';
    pub const PERSON: char = '\u{e7fd}';
    pub const STAR: char = '\u{e838}';
    pub const HISTORY: char = '\u{e889}';
    pub const CLOSE: char = '\u{e5cd}';
    pub const RING: char = '\u{e0d1}';
}
