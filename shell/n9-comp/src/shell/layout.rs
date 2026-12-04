//! Output geometry for phone windows.
//!
//! Live layout uses the layer-map non-exclusive zone (client exclusive zones).
//! [`app_rect`] is the pure form of that inset math for tests.
//! [`plan_toplevel`] is the pure phone placement for an xdg toplevel: fullscreen
//! video, a parented dialog, or a maximized app. It does not look at app_id.

use smithay::{
    desktop::layer_map_for_output,
    output::Output,
    utils::{Logical, Point, Rectangle, Size},
};

/// Rectangle left for application windows after exclusive insets.
///
/// `top`/`bottom`/`left`/`right` are the exclusive distances, not hardcoded
/// status-bar or gesture-bar sizes.
pub fn app_rect(
    output: Size<i32, Logical>,
    top: i32,
    bottom: i32,
    left: i32,
    right: i32,
) -> Rectangle<i32, Logical> {
    let width = (output.w - left - right).max(0);
    let height = (output.h - top - bottom).max(0);
    Rectangle::new(Point::from((left, top)), Size::from((width, height)))
}

pub(super) fn output_logical_size(output: &Output) -> Size<i32, Logical> {
    output
        .current_mode()
        .map(|mode| {
            let logical = mode
                .size
                .to_f64()
                .to_logical(output.current_scale().fractional_scale())
                .to_i32_round();
            output.current_transform().transform_size(logical)
        })
        .unwrap_or_else(|| Size::from((0, 0)))
}

/// Output-local rectangle covering the whole panel.
pub(super) fn output_rect(output: &Output) -> Rectangle<i32, Logical> {
    Rectangle::from_size(output_logical_size(output))
}

/// Where xdg toplevels sit: the layer map's non-exclusive zone.
///
/// An empty zone (exclusive regions ate the panel) falls back to the full output,
/// which is also what the map reports before any layer is mapped.
pub(super) fn non_exclusive_zone(output: &Output) -> Rectangle<i32, Logical> {
    let map = layer_map_for_output(output);
    let zone = map.non_exclusive_zone();
    let zone = if zone.size.w > 0 && zone.size.h > 0 {
        zone
    } else {
        output_rect(output)
    };
    let bar = map
        .layers()
        .find(|l| l.namespace() == GESTURE_BAR_NS)
        .and_then(|l| map.layer_geometry(l));
    reserve_gesture_bar(zone, bar)
}

/// Namespace полосы жестов n9-shell. Оболочка ставит её с exclusive -1, у кромки экрана.
pub const GESTURE_BAR_NS: &str = "n9-gesture";

/// Окна не заходят под полосу жестов. Клавиатура (exclusive у нижней кромки)
/// уже подняла зону выше полосы — тогда ничего не режем: полоса лежит под клавиатурой,
/// как ручка навигации под IME в Android. Спрятанная оболочкой полоса (за экраном)
/// зону не трогает.
pub fn reserve_gesture_bar(
    zone: Rectangle<i32, Logical>,
    bar: Option<Rectangle<i32, Logical>>,
) -> Rectangle<i32, Logical> {
    let Some(bar) = bar else { return zone };
    let bottom = zone.loc.y + zone.size.h;
    let top = bar.loc.y;
    if bar.size.h <= 0 || top >= bottom || top <= zone.loc.y {
        return zone;
    }
    Rectangle::new(zone.loc, Size::from((zone.size.w, top - zone.loc.y)))
}

/// Placement of one xdg toplevel. `origin` is the top-left of the window
/// geometry in output-local logical coordinates.
///
/// Wired from `xdg.rs` (that file is not owned here).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToplevelPlan {
    pub size: Size<i32, Logical>,
    pub origin: Point<i32, Logical>,
    pub maximized: bool,
    pub fullscreen: bool,
}

/// Phone portrait plan for Kirigami/Qt toplevels.
///
/// * `wants_fullscreen && !has_parent` covers the whole output (video above
///   the status bar): not maximized.
/// * `has_parent` is a dialog, even if it also asked to go fullscreen. A zero
///   min or max on an axis is unconstrained. Both requested axes must be
///   positive; otherwise each axis starts at `min(zone, max(min, 4/5 zone))`.
///   The result is then clamped up to min, down to max, and into the zone,
///   and centered.
/// * Otherwise the window fills the zone and stays maximized. Unmaximize does
///   not produce a floating window.
///
/// Negative sizes are zero. An empty output collapses fullscreen; an empty
/// zone collapses the app and dialog plans. Neither panics.
#[allow(dead_code)]
pub fn plan_toplevel(
    output: Rectangle<i32, Logical>,
    zone: Rectangle<i32, Logical>,
    requested: Size<i32, Logical>,
    min_size: Size<i32, Logical>,
    max_size: Size<i32, Logical>,
    has_parent: bool,
    wants_fullscreen: bool,
) -> ToplevelPlan {
    if wants_fullscreen && !has_parent {
        return plan_fullscreen(output);
    }
    if has_parent {
        return plan_dialog(zone, requested, min_size, max_size);
    }
    plan_app(zone)
}

fn plan_fullscreen(output: Rectangle<i32, Logical>) -> ToplevelPlan {
    match placed_size(output.size) {
        Some(size) => ToplevelPlan {
            size,
            origin: output.loc,
            maximized: false,
            fullscreen: true,
        },
        None => zero_plan(output.loc, false, true),
    }
}

fn plan_app(zone: Rectangle<i32, Logical>) -> ToplevelPlan {
    match placed_size(zone.size) {
        Some(size) => ToplevelPlan {
            size,
            origin: zone.loc,
            maximized: true,
            fullscreen: false,
        },
        None => zero_plan(zone.loc, true, false),
    }
}

fn plan_dialog(
    zone: Rectangle<i32, Logical>,
    requested: Size<i32, Logical>,
    min_size: Size<i32, Logical>,
    max_size: Size<i32, Logical>,
) -> ToplevelPlan {
    let Some(zone_size) = placed_size(zone.size) else {
        return zero_plan(zone.loc, false, false);
    };
    let size = dialog_size(zone_size, requested, min_size, max_size);
    let origin = Point::from((
        zone.loc.x.saturating_add(zone_size.w.saturating_sub(size.w) / 2),
        zone.loc.y.saturating_add(zone_size.h.saturating_sub(size.h) / 2),
    ));
    ToplevelPlan {
        size,
        origin,
        maximized: false,
        fullscreen: false,
    }
}

fn dialog_size(
    zone: Size<i32, Logical>,
    requested: Size<i32, Logical>,
    min_size: Size<i32, Logical>,
    max_size: Size<i32, Logical>,
) -> Size<i32, Logical> {
    let req_w = requested.w.max(0);
    let req_h = requested.h.max(0);
    let both = req_w > 0 && req_h > 0;
    Size::from((
        dialog_axis(both, req_w, min_size.w, max_size.w, zone.w),
        dialog_axis(both, req_h, min_size.h, max_size.h, zone.h),
    ))
}

fn dialog_axis(use_requested: bool, requested: i32, min_v: i32, max_v: i32, zone_v: i32) -> i32 {
    let min_v = min_v.max(0);
    let max_v = max_v.max(0);
    let zone_v = zone_v.max(0);
    let mut size = if use_requested {
        requested.max(0)
    } else {
        let four_fifths = zone_v.saturating_mul(4) / 5;
        zone_v.min(min_v.max(four_fifths))
    };
    if min_v > 0 {
        size = size.max(min_v);
    }
    if max_v > 0 {
        size = size.min(max_v);
    }
    size.min(zone_v).max(0)
}

/// `None` when either axis is missing. Negatives count as zero.
fn placed_size(size: Size<i32, Logical>) -> Option<Size<i32, Logical>> {
    let w = size.w.max(0);
    let h = size.h.max(0);
    if w == 0 || h == 0 {
        None
    } else {
        Some(Size::from((w, h)))
    }
}

fn zero_plan(origin: Point<i32, Logical>, maximized: bool, fullscreen: bool) -> ToplevelPlan {
    ToplevelPlan {
        size: Size::from((0, 0)),
        origin,
        maximized,
        fullscreen,
    }
}

#[cfg(test)]
mod tests {
    use super::{app_rect, plan_toplevel, reserve_gesture_bar};
    use smithay::utils::{Logical, Point, Rectangle, Size};

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new(Point::from((x, y)), Size::from((w, h)))
    }

    #[test]
    fn gesture_bar_trims_zone_without_keyboard() {
        // 393×816: бар 30 сверху, полоса 20 у низа, клавиатуры нет.
        let zone = r(0, 30, 393, 786);
        assert_eq!(reserve_gesture_bar(zone, Some(r(0, 796, 393, 20))), r(0, 30, 393, 766));
    }

    #[test]
    fn keyboard_covers_gesture_bar() {
        // Клавиатура 300 у низа: зона кончается на 516, полоса 796 ниже — не режем.
        let zone = r(0, 30, 393, 486);
        assert_eq!(reserve_gesture_bar(zone, Some(r(0, 796, 393, 20))), zone);
    }

    #[test]
    fn parked_or_missing_bar_keeps_zone() {
        let zone = r(0, 30, 393, 786);
        assert_eq!(reserve_gesture_bar(zone, None), zone);
        assert_eq!(reserve_gesture_bar(zone, Some(r(0, 5000, 393, 20))), zone);
        assert_eq!(reserve_gesture_bar(zone, Some(r(0, -5000, 393, 20))), zone);
    }

    #[test]
    fn portrait_panel_top_and_bottom_insets() {
        // 393×851 dp, status 30, gesture 20, no side insets.
        let output = Size::<i32, Logical>::from((393, 851));
        let rect = app_rect(output, 30, 20, 0, 0);
        assert_eq!(rect.loc, Point::from((0, 30)));
        assert_eq!(rect.size, Size::from((393, 801)));
    }

    #[test]
    fn side_insets_shrink_width() {
        let output = Size::<i32, Logical>::from((393, 851));
        let rect = app_rect(output, 30, 20, 16, 24);
        assert_eq!(rect.loc, Point::from((16, 30)));
        assert_eq!(rect.size, Size::from((353, 801)));
    }

    #[test]
    fn insets_larger_than_output_clamp_to_empty() {
        let output = Size::<i32, Logical>::from((100, 80));
        let rect = app_rect(output, 50, 50, 70, 70);
        assert_eq!(rect.loc, Point::from((70, 50)));
        assert_eq!(rect.size, Size::from((0, 0)));
    }

    fn phone() -> (Rectangle<i32, Logical>, Rectangle<i32, Logical>) {
        let output = Rectangle::new(Point::from((0, 0)), Size::from((393, 851)));
        let zone = Rectangle::new(Point::from((0, 30)), Size::from((393, 801)));
        (output, zone)
    }

    /// Field writes, so a negative component does not trip `Size::new`.
    fn raw_size(w: i32, h: i32) -> Size<i32, Logical> {
        let mut size = Size::from((0, 0));
        size.w = w;
        size.h = h;
        size
    }

    fn raw_rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        let mut rect = Rectangle::new(Point::from((x, y)), Size::from((0, 0)));
        rect.size.w = w;
        rect.size.h = h;
        rect
    }

    fn assert_plan(
        output: Rectangle<i32, Logical>,
        zone: Rectangle<i32, Logical>,
        requested: Size<i32, Logical>,
        min_size: Size<i32, Logical>,
        max_size: Size<i32, Logical>,
        has_parent: bool,
        wants_fullscreen: bool,
        origin: (i32, i32),
        size: (i32, i32),
        maximized: bool,
        fullscreen: bool,
    ) {
        let plan = plan_toplevel(
            output,
            zone,
            requested,
            min_size,
            max_size,
            has_parent,
            wants_fullscreen,
        );
        assert_eq!(plan.origin, Point::from(origin));
        assert_eq!(plan.size, Size::from(size));
        assert_eq!(plan.maximized, maximized);
        assert_eq!(plan.fullscreen, fullscreen);
    }

    #[test]
    fn app_fills_zone_not_the_output() {
        // 393×851 output, status inset 30 → zone 393×801. Requested/min/max
        // must not turn a phone app (or an unmaximize) into a floating window.
        let (output, zone) = phone();
        assert_plan(
            output,
            zone,
            raw_size(200, 120),
            raw_size(50, 40),
            raw_size(100, 80),
            false,
            false,
            (0, 30),
            (393, 801),
            true,
            false,
        );
    }

    #[test]
    fn dialog_requested_is_centered_in_zone() {
        let (output, zone) = phone();
        // (393-200)/2 = 96, (801-120)/2 = 340, plus zone origin y = 30.
        assert_plan(
            output,
            zone,
            raw_size(200, 120),
            raw_size(0, 0),
            raw_size(0, 0),
            true,
            false,
            (96, 370),
            (200, 120),
            false,
            false,
        );
    }

    #[test]
    fn fullscreen_covers_the_whole_output() {
        let (output, zone) = phone();
        assert_plan(
            output,
            zone,
            raw_size(200, 120),
            raw_size(800, 900),
            raw_size(10, 10),
            false,
            true,
            (0, 0),
            (393, 851),
            false,
            true,
        );
    }

    #[test]
    fn dialog_min_size_raises_requested() {
        let (output, zone) = phone();
        // (393-300)/2 = 46, (801-400)/2 = 200, y = 230.
        assert_plan(
            output,
            zone,
            raw_size(200, 120),
            raw_size(300, 400),
            raw_size(0, 0),
            true,
            false,
            (46, 230),
            (300, 400),
            false,
            false,
        );
    }

    #[test]
    fn dialog_max_size_shrinks_requested() {
        let (output, zone) = phone();
        // (393-100)/2 = 146, (801-80)/2 = 360, y = 390.
        assert_plan(
            output,
            zone,
            raw_size(200, 120),
            raw_size(0, 0),
            raw_size(100, 80),
            true,
            false,
            (146, 390),
            (100, 80),
            false,
            false,
        );
    }

    #[test]
    fn parent_fullscreen_stays_a_dialog() {
        let (output, zone) = phone();
        assert_plan(
            output,
            zone,
            raw_size(200, 120),
            raw_size(0, 0),
            raw_size(0, 0),
            true,
            true,
            (96, 370),
            (200, 120),
            false,
            false,
        );
    }

    #[test]
    fn dialog_without_both_axes_uses_four_fifths() {
        let (output, zone) = phone();
        // 393*4/5 = 314, 801*4/5 = 640. One positive axis is not a request.
        // (393-314)/2 = 39, (801-640)/2 = 80, y = 110.
        assert_plan(
            output,
            zone,
            raw_size(200, 0),
            raw_size(0, 0),
            raw_size(0, 0),
            true,
            false,
            (39, 110),
            (314, 640),
            false,
            false,
        );
    }

    #[test]
    fn dialog_min_above_four_fifths_and_max_after_min() {
        let (output, zone) = phone();
        // min wins over 4/5, then still fits the zone: 350×700.
        // (393-350)/2 = 21, (801-700)/2 = 50, y = 80.
        assert_plan(
            output,
            zone,
            raw_size(0, 0),
            raw_size(350, 700),
            raw_size(0, 0),
            true,
            false,
            (21, 80),
            (350, 700),
            false,
            false,
        );
        // min raises, max then shrinks, zone wins if min exceeds it.
        assert_plan(
            output,
            zone,
            raw_size(200, 120),
            raw_size(500, 900),
            raw_size(100, 80),
            true,
            false,
            (146, 390),
            (100, 80),
            false,
            false,
        );
        assert_plan(
            output,
            zone,
            raw_size(10, 10),
            raw_size(500, 900),
            raw_size(0, 0),
            true,
            false,
            (0, 30),
            (393, 801),
            false,
            false,
        );
    }

    #[test]
    fn negative_sizes_and_empty_rects_do_not_panic() {
        let (output, zone) = phone();
        assert_plan(
            output,
            zone,
            raw_size(-40, -10),
            raw_size(-5, -8),
            raw_size(-1, -1),
            true,
            false,
            (39, 110),
            (314, 640),
            false,
            false,
        );

        assert_plan(
            raw_rect(7, 8, -1, 851),
            zone,
            raw_size(200, 120),
            raw_size(0, 0),
            raw_size(0, 0),
            false,
            true,
            (7, 8),
            (0, 0),
            false,
            true,
        );
        assert_plan(
            output,
            raw_rect(4, 9, 0, 100),
            raw_size(200, 120),
            raw_size(50, 40),
            raw_size(0, 0),
            false,
            false,
            (4, 9),
            (0, 0),
            true,
            false,
        );
        assert_plan(
            output,
            raw_rect(5, 6, 100, -4),
            raw_size(200, 120),
            raw_size(10, 10),
            raw_size(50, 50),
            true,
            true,
            (5, 6),
            (0, 0),
            false,
            false,
        );
        // App placement does not read the output, so an empty output is irrelevant.
        assert_plan(
            raw_rect(0, 0, 0, 0),
            zone,
            raw_size(0, 0),
            raw_size(0, 0),
            raw_size(0, 0),
            false,
            false,
            (0, 30),
            (393, 801),
            true,
            false,
        );
    }
}
