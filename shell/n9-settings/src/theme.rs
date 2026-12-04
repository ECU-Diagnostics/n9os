//! Палитра Breeze (светлая, Plasma Mobile) и значки Material Icons Round.
//! Логический размер дампа: DUMP_W / DUMP_SCALE × DUMP_H / DUMP_SCALE.
//! Константы — светлая тема. Тёмный хром даёт `live`, кегль — `dp_text`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub const BG: [u8; 3] = [0xef, 0xf0, 0xf1];
pub const SURFACE: [u8; 3] = [0xfc, 0xfc, 0xfc];
pub const TILE_OFF: [u8; 3] = [0xe6, 0xe8, 0xeb];
pub const PRIMARY: [u8; 3] = [0x3d, 0xae, 0xe9];
pub const ON_PRIMARY: [u8; 3] = [0xff, 0xff, 0xff];
pub const TEXT: [u8; 3] = [0x23, 0x26, 0x29];
pub const TEXT_DIM: [u8; 3] = [0x5c, 0x61, 0x66];
pub const ERROR: [u8; 3] = [0xda, 0x44, 0x53];
pub const WHITE: [u8; 3] = [0xff, 0xff, 0xff];

/// Активная плитка / нажатый ряд.
pub const HIGHLIGHT: [u8; 3] = [0xb3, 0xdc, 0xf4];
/// Карточка списка.
pub const CARD: [u8; 3] = [0xfc, 0xfc, 0xfc];
/// Линия шапки и разделители.
pub const SEPARATOR: [u8; 3] = [0xd6, 0xd8, 0xda];
/// Акцент Breeze, тот же #3daee9.
pub const ACCENT: [u8; 3] = PRIMARY;

/// Цветные кружки значков — насыщенные, как у Plasma Mobile на светлом фоне.
pub const BLUE: [u8; 3] = [0x1a, 0x73, 0xe8];
pub const BLUE2: [u8; 3] = [0x42, 0x85, 0xf4];
pub const GREEN: [u8; 3] = [0x1e, 0x8e, 0x3e];
pub const PURPLE: [u8; 3] = [0xa1, 0x42, 0xf4];
pub const ORANGE: [u8; 3] = [0xe3, 0x74, 0x00];
pub const TEAL: [u8; 3] = [0x00, 0x89, 0x7b];
pub const GREY: [u8; 3] = [0x5f, 0x63, 0x68];

pub const WIFI: char = '\u{e63e}';
pub const WIFI_OFF: char = '\u{e1da}';
pub const WIFI_LOCK: char = '\u{e1e1}';
pub const SIGNAL: char = '\u{e1d8}';
pub const IMAGE: char = '\u{e3f4}';
pub const BT: char = '\u{e1a7}';
pub const BT_SEARCH: char = '\u{e1aa}';
pub const CELL: char = '\u{ebba}';
pub const SIM: char = '\u{e32b}';
/// Солнце (`wb_sunny`). `brightness_high` (U+E1AC) на 22 dp читается как шестерёнка.
pub const BRIGHT: char = '\u{e430}';
pub const DARK: char = '\u{e51c}';
pub const VOLUME: char = '\u{e050}';
pub const VOLUME_OFF: char = '\u{e04f}';
pub const RING: char = '\u{e0d1}';
pub const BATTERY: char = '\u{e1a4}';
pub const STORAGE: char = '\u{e1db}';
pub const APPS: char = '\u{e5c3}';
pub const SCHEDULE: char = '\u{e8b5}';
pub const PHONE: char = '\u{e324}';
pub const CHEVRON: char = '\u{e5cc}';
pub const BACK: char = '\u{e5c4}';
pub const LOCK: char = '\u{e897}';
pub const DELETE: char = '\u{e872}';
pub const CHECK: char = '\u{e5ca}';
pub const CLOSE: char = '\u{e5cd}';
pub const INFO: char = '\u{e88e}';
pub const MUSIC: char = '\u{e405}';
pub const SEARCH: char = '\u{e8b6}';

/// Панель по умолчанию; в живой работе размер из configure/wl_output.
pub const DUMP_W: u32 = n9_gfx::panel::PANEL_W;
pub const DUMP_H: u32 = n9_gfx::panel::PANEL_H;
pub const DUMP_SCALE: f32 = n9_gfx::panel::SCALE;

/// Логический размер кадра дампа, dp.
pub fn dump_logical() -> (f32, f32) {
    (DUMP_W as f32 / DUMP_SCALE, DUMP_H as f32 / DUMP_SCALE)
}

/// Светлая тема при старте процесса. Без mutex: тесты только читают и пишут атом.
static THEME_DARK: AtomicBool = AtomicBool::new(false);
/// Масштаб шрифта в сотых: 100, 115 или 130.
static FONT_HUNDREDTHS: AtomicU32 = AtomicU32::new(100);

pub fn set_dark(dark: bool) {
    THEME_DARK.store(dark, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    THEME_DARK.load(Ordering::Relaxed)
}

pub fn set_font_scale(scale: f32) {
    FONT_HUNDREDTHS.store(snap_font_hundredths(scale), Ordering::Relaxed);
}

pub fn font_scale() -> f32 {
    match FONT_HUNDREDTHS.load(Ordering::Relaxed) {
        115 => 1.15,
        130 => 1.30,
        _ => 1.0,
    }
}

/// size * текущий масштаб. Масштаб только 1.0, 1.15 или 1.30 (ближайший; не-число и мусор → 1.0).
pub fn dp_text(size: f32) -> f32 {
    size * font_scale()
}

/// В тёмной теме подменяет только светлые цвета хрома. Акценты не трогает.
pub fn live(c: [u8; 3]) -> [u8; 3] {
    if !is_dark() {
        return c;
    }
    if c == BG {
        [0x1b, 0x1e, 0x22]
    } else if c == SURFACE || c == CARD {
        [0x23, 0x27, 0x2b]
    } else if c == TEXT {
        [0xef, 0xf0, 0xf1]
    } else if c == TEXT_DIM {
        [0xa8, 0xac, 0xb0]
    } else if c == SEPARATOR || c == TILE_OFF {
        [0x3c, 0x41, 0x46]
    } else if c == HIGHLIGHT {
        [0x1d, 0x4f, 0x6e]
    } else {
        c
    }
}

fn snap_font_hundredths(scale: f32) -> u32 {
    if !scale.is_finite() {
        return 100;
    }
    const STEPS: [(f32, u32); 3] = [(1.0, 100), (1.15, 115), (1.30, 130)];
    let mut best = 100u32;
    let mut best_d = f32::MAX;
    for (value, stored) in STEPS {
        let d = (scale - value).abs();
        if d < best_d {
            best_d = d;
            best = stored;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ResetTheme;
    impl Drop for ResetTheme {
        fn drop(&mut self) {
            set_dark(false);
            set_font_scale(1.0);
        }
    }

    #[test]
    fn light_identity_dark_chrome_font_snap() {
        let _reset = ResetTheme;
        set_dark(false);
        set_font_scale(1.0);
        assert!(!is_dark());
        assert_eq!(font_scale(), 1.0);

        let light = [
            BG, SURFACE, CARD, TEXT, TEXT_DIM, SEPARATOR, TILE_OFF, HIGHLIGHT, PRIMARY, WHITE,
            ON_PRIMARY, ERROR, ACCENT, BLUE, BLUE2, GREEN, PURPLE, ORANGE, TEAL, GREY, [1, 2, 3],
            [0x1b, 0x1e, 0x22],
        ];
        for c in light {
            assert_eq!(live(c), c);
        }

        set_dark(true);
        assert!(is_dark());
        assert_eq!(live(BG), [0x1b, 0x1e, 0x22]);
        assert_eq!(live(SURFACE), [0x23, 0x27, 0x2b]);
        assert_eq!(live(CARD), [0x23, 0x27, 0x2b]);
        assert_eq!(live(TEXT), [0xef, 0xf0, 0xf1]);
        assert_eq!(live(TEXT_DIM), [0xa8, 0xac, 0xb0]);
        assert_eq!(live(SEPARATOR), [0x3c, 0x41, 0x46]);
        assert_eq!(live(TILE_OFF), [0x3c, 0x41, 0x46]);
        assert_eq!(live(HIGHLIGHT), [0x1d, 0x4f, 0x6e]);
        assert_eq!(live(PRIMARY), PRIMARY);
        assert_eq!(live(WHITE), WHITE);
        assert_eq!(live(ON_PRIMARY), ON_PRIMARY);
        assert_eq!(live(ERROR), ERROR);
        assert_eq!(live(ACCENT), ACCENT);
        for c in [BLUE, BLUE2, GREEN, PURPLE, ORANGE, TEAL, GREY, [9, 8, 7]] {
            assert_eq!(live(c), c);
        }

        set_font_scale(1.12);
        assert_eq!(font_scale(), 1.15);
        set_font_scale(1.30);
        assert_eq!(font_scale(), 1.30);
        set_font_scale(f32::NAN);
        assert_eq!(font_scale(), 1.0);
        set_font_scale(1.15);
        assert_eq!(dp_text(16.0), 18.4);

        set_dark(false);
        set_font_scale(1.0);
        assert!(!is_dark());
        assert_eq!(font_scale(), 1.0);
        assert_eq!(live(BG), BG);
    }
}
