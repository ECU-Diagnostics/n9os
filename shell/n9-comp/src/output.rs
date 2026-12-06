use smithay::{
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::wayland_server::DisplayHandle,
    utils::Transform,
};

use std::sync::atomic::{AtomicI32, Ordering};

pub const PANEL_W: i32 = 1080;
/// Реальный режим hx83112a (DRM, снято на телефоне 23.10): 1080×2244, не 2340.
/// 2244 / 2.75 = 816 dp ровно. Другой высоте служит [`set_panel_height`] (headless).
pub const PANEL_H: i32 = 2244;
pub const PANEL_SCALE: f64 = 2.75;

static PANEL_H_OVERRIDE: AtomicI32 = AtomicI32::new(0);

/// Высота headless-выхода в физических пикселях. Вызывать до создания выхода.
/// Значения вне 480..=8192 игнорируются.
pub fn set_panel_height(height: i32) -> bool {
    if (480..=8192).contains(&height) {
        PANEL_H_OVERRIDE.store(height, Ordering::Relaxed);
        true
    } else {
        false
    }
}

/// Физический размер выхода, пока нет настоящего режима (headless, запасной путь).
pub fn panel_size() -> (i32, i32) {
    let over = PANEL_H_OVERRIDE.load(Ordering::Relaxed);
    (PANEL_W, if over > 0 { over } else { PANEL_H })
}

/// `N9_PANEL_H` разбирается так же, как `--panel-height`.
pub fn parse_panel_height(raw: &str) -> Option<i32> {
    raw.trim().parse::<i32>().ok().filter(|h| (480..=8192).contains(h))
}

/// Integer `wl_output.scale` for clients that do not use fractional-scale.
///
/// Smithay 24647fc8 `Scale::integer_scale` for `Fractional` is the same `ceil`
/// (`src/output.rs`). `2.75` becomes `3`. The panel itself stays
/// [`Scale::Fractional`]: `Integer(3)` would shrink 1080×2244 to 360×748 dp.
pub fn integer_output_scale(fractional: f64) -> i32 {
    fractional.ceil() as i32
}

/// Phone panel. The wl_output global is created by the caller.
pub fn create_panel(dh: &DisplayHandle) -> Output {
    let _ = dh;
    let output = Output::new(
        "DSI-1".to_string(),
        PhysicalProperties {
            size: (68, 147).into(),
            subpixel: Subpixel::Unknown,
            make: "Meizu".into(),
            model: "Note 9".into(),
            serial_number: "unknown".into(),
        },
    );
    let mode = Mode {
        size: panel_size().into(),
        refresh: 60_000,
    };
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        // Not Integer(3). Bind sends wl_output.scale = integer_scale() = 3,
        // while logical layout uses fractional_scale() = 2.75 → 393×816.
        Some(Scale::Fractional(PANEL_SCALE)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    output
}

/// Масштаб в 120-х долях, если он в разумных пределах 1.0..=4.0 (иначе None).
pub fn scale_120ths(scale: f64) -> Option<u32> {
    (scale.is_finite() && (1.0..=4.0).contains(&scale)).then(|| (scale * 120.0).round() as u32)
}

static SCALE_BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Масштаб для свойства D-Bus (поток шины не видит Output): последнее применённое значение.
pub fn current_scale_hint() -> f64 {
    let bits = SCALE_BITS.load(std::sync::atomic::Ordering::Relaxed);
    if bits == 0 { PANEL_SCALE } else { f64::from_bits(bits) }
}

/// Запомнить масштаб для `current_scale_hint` (бэкенд зовёт при старте, apply_scale — при смене).
pub fn note_scale(scale: f64) {
    SCALE_BITS.store(scale.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// Сменить масштаб выхода на лету: wl_output/fractional-scale всем поверхностям,
/// перераскладка слоёв (оболочка, клавиатура) и новые размеры окон.
pub fn apply_scale(state: &mut crate::state::N9State, scale: f64) {
    use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};
    use smithay::wayland::fractional_scale::with_fractional_scale;
    if (state.output.current_scale().fractional_scale() - scale).abs() < 0.001 {
        return;
    }
    state.output.change_current_state(None, None, Some(Scale::Fractional(scale)), None);
    note_scale(scale);
    let advertise = |root: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface| {
        with_surface_tree_downward(
            root,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |_, states, _| with_fractional_scale(states, |f| f.set_preferred_scale(scale)),
            |_, _, _| true,
        );
    };
    let toplevels: Vec<_> = state.xdg_shell_state.toplevel_surfaces().to_vec();
    for t in &toplevels {
        advertise(t.wl_surface());
    }
    {
        let mut map = smithay::desktop::layer_map_for_output(&state.output);
        for layer in map.layers() {
            advertise(layer.wl_surface());
        }
        map.arrange();
    }
    for t in &toplevels {
        crate::shell::xdg_reconfigure(state, t);
    }
    state.needs_redraw = true;
    tracing::info!(scale, "масштаб выхода сменён");
}

#[cfg(test)]
mod tests {
    use super::{integer_output_scale, PANEL_H, PANEL_SCALE, PANEL_W};
    use smithay::{
        output::Scale,
        utils::{Physical, Size},
    };

    #[test]
    fn scale_bounds() {
        assert_eq!(super::scale_120ths(2.75), Some(330));
        assert_eq!(super::scale_120ths(1.75), Some(210));
        assert_eq!(super::scale_120ths(0.5), None);
        assert_eq!(super::scale_120ths(f64::NAN), None);
        assert_eq!(super::scale_120ths(9.0), None);
    }

    #[test]
    fn fractional_2_75_advertises_integer_3_and_logical_393x816() {
        assert_eq!(PANEL_SCALE, 2.75);
        assert_eq!(integer_output_scale(PANEL_SCALE), 3);
        assert_eq!(integer_output_scale(1.0), 1);
        assert_eq!(integer_output_scale(2.01), 3);

        let scale = Scale::Fractional(PANEL_SCALE);
        assert_eq!(scale.fractional_scale(), PANEL_SCALE);
        assert_eq!(scale.integer_scale(), 3);
        assert_eq!(scale.integer_scale(), integer_output_scale(PANEL_SCALE));

        let logical = Size::<i32, Physical>::from((PANEL_W, PANEL_H))
            .to_f64()
            .to_logical(scale.fractional_scale())
            .to_i32_round::<i32>();
        assert_eq!((logical.w, logical.h), (393, 816));

        let as_integer_3 = Size::<i32, Physical>::from((PANEL_W, PANEL_H))
            .to_f64()
            .to_logical(Scale::Integer(3).fractional_scale())
            .to_i32_round::<i32>();
        assert_eq!((as_integer_3.w, as_integer_3.h), (360, 748));
    }

    #[test]
    fn panel_height_parse_rejects_garbage() {
        assert_eq!(super::parse_panel_height("2340"), Some(2340));
        assert_eq!(super::parse_panel_height(" 2244\n"), Some(2244));
        assert_eq!(super::parse_panel_height("0"), None);
        assert_eq!(super::parse_panel_height("abc"), None);
        assert_eq!(super::parse_panel_height("99999"), None);
        assert_eq!(super::parse_panel_height("-5"), None);
    }

    #[test]
    fn default_panel_is_the_real_mode() {
        assert_eq!((PANEL_W, PANEL_H), (1080, 2244));
    }
}
