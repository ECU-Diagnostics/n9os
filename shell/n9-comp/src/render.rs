use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            damage::OutputDamageTracker,
            element::{
                solid::SolidColorRenderElement,
                surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
                texture::TextureRenderElement,
                utils::{CropRenderElement, RescaleRenderElement},
                Element, Kind,
            },
            Color32F, ExportMem, ImportAll, ImportMem, Renderer, Texture, TextureMapping,
        },
    },
    desktop::utils::{
        send_frames_surface_tree, take_presentation_feedback_surface_tree,
        OutputPresentationFeedback,
    },
    reexports::{
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Buffer as BufferCoord, Physical, Point, Rectangle, Scale},
    wayland::presentation::Refresh,
};

use crate::{shell, state::N9State};

const CLEAR: Color32F = Color32F::new(17.0 / 255.0, 19.0 / 255.0, 24.0 / 255.0, 1.0);

static PRESENT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Пиксели damage последнего `draw_frame`. 0 — кадр пропущен. Relaxed: только счётчик.
pub static LAST_DAMAGE_PX: AtomicU64 = AtomicU64::new(0);

/// Gain at or above this is "about 65535": skip the multiply so the frame stays byte-identical.
const NIGHT_IDENTITY: u16 = 65000;

static APPLIED_NIGHT: Mutex<Option<[u16; 3]>> = Mutex::new(None);

smithay::backend::renderer::element::render_elements! {
    pub N9RenderElement<R> where R: ImportAll + ImportMem;
    Surface = WaylandSurfaceRenderElement<R>,
    Rescale = RescaleRenderElement<WaylandSurfaceRenderElement<R>>,
    Card = CropRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<R>>>,
    Texture = TextureRenderElement<<R as smithay::backend::renderer::RendererSuper>::TextureId>,
    Solid = SolidColorRenderElement,
}

/// Front-to-back render elements of [`shell::scene`] and the surfaces drawn.
///
/// Shared by DRM, headless and winit: one transform for every backend.
/// A window tree is placed at `location + shift` and scaled about one
/// `pivot`, so subsurfaces and popups move with their parent.
pub fn scene_elements<R>(
    renderer: &mut R,
    state: &N9State,
    now: Instant,
) -> (Vec<N9RenderElement<R>>, Vec<WlSurface>)
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + Texture + 'static,
{
    let scale = state.output.current_scale().fractional_scale();
    let scene = shell::scene(state, now);
    let mut surfaces = Vec::new();
    let mut elements: Vec<N9RenderElement<R>> = Vec::new();
    // Курсор мыши поверх всего (первый в front→back).
    match crate::input::cursor_draw(state) {
        Some(crate::input::CursorDraw::Arrow(pos)) => {
            crate::decor::push_cursor(renderer, pos, scale, &mut elements);
        }
        Some(crate::input::CursorDraw::Surface(surface, origin)) => {
            let loc = origin.to_physical(scale);
            let location: Point<i32, Physical> = Point::from((loc.x.round() as i32, loc.y.round() as i32));
            let tree: Vec<WaylandSurfaceRenderElement<R>> =
                render_elements_from_surface_tree(renderer, &surface, location, scale, 1.0, Kind::Unspecified);
            elements.extend(tree.into_iter().map(N9RenderElement::Surface));
            surfaces.push(surface);
        }
        None => {}
    }
    // Shell stacks back→front. Renderers want front→back.
    for item in scene.iter().rev() {
        match item {
            shell::SceneItem::Surface(item) => {
                surfaces.push(item.surface.clone());
                push_item(renderer, item, scale, &mut elements);
            }
            shell::SceneItem::Decor(decor) => {
                crate::decor::push_decor(renderer, decor, scale, &mut elements);
            }
        }
    }
    (elements, surfaces)
}

fn push_item<R>(renderer: &mut R, item: &shell::DrawItem, scale: f64, out: &mut Vec<N9RenderElement<R>>)
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + Texture + 'static,
{
    let loc = (item.location.to_f64() + item.shift).to_physical(scale);
    let location: Point<i32, Physical> = Point::from((loc.x.round() as i32, loc.y.round() as i32));
    let tree: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(
        renderer,
        &item.surface,
        location,
        scale,
        item.alpha,
        Kind::Unspecified,
    );
    let rescale = item.extra_scale.is_finite() && (item.extra_scale - 1.0).abs() > 0.0001;
    let factor = if rescale { item.extra_scale } else { 1.0 };
    let crop = item.crop.map(|rect| crate::decor::phys_rect(rect, scale));
    let pivot = item.pivot.map(|p| {
        let p = p.to_physical(scale);
        Point::<i32, Physical>::from((p.x.round() as i32, p.y.round() as i32))
    });
    for element in tree {
        if !rescale && crop.is_none() {
            out.push(N9RenderElement::Surface(element));
            continue;
        }
        let origin = pivot.unwrap_or_else(|| {
            let geo = element.geometry(Scale::from(scale));
            Point::from((geo.loc.x + geo.size.w / 2, geo.loc.y + geo.size.h / 2))
        });
        let scaled = RescaleRenderElement::from_element(element, origin, factor);
        match crop {
            Some(rect) => {
                if let Some(cropped) = CropRenderElement::from_element(scaled, Scale::from(scale), rect) {
                    out.push(N9RenderElement::Card(cropped));
                }
            }
            None => out.push(N9RenderElement::Rescale(scaled)),
        }
    }
}

/// Tightly packed RGBA8, row 0 at the top. Pure red is `FF 00 00 FF`.
pub struct FramePixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// `framebuffer` and `age` are required: smithay renderers expose no default
/// framebuffer, and [`OutputDamageTracker::render_output`] takes both.
/// `Ok(None)` means the tracker skipped the frame; keep the previous pixels.
pub fn draw_frame<R>(
    renderer: &mut R,
    framebuffer: &mut R::Framebuffer<'_>,
    age: usize,
    state: &N9State,
    now: Instant,
    damage_tracker: &mut OutputDamageTracker,
) -> Result<Option<FramePixels>, String>
where
    R: Renderer + ImportAll + ImportMem + ExportMem,
    R::TextureId: Clone + Texture + 'static,
    R::Error: std::error::Error,
{
    let output_scale = state.output.current_scale().fractional_scale();
    let (elements, surfaces) = scene_elements(renderer, state, now);

    let rendered = damage_tracker
        .render_output(renderer, framebuffer, age, &elements, CLEAR)
        .map_err(|err| err.to_string())?;

    // Смещение layer-поверхности (location в DrawItem) повреждает только
    // объединение старого и нового места силами smithay. Клиент не должен
    // присылать новый буфер, если пиксели те же. CLEAR — фон трекера, не полный clear.
    let output_area = state
        .output
        .current_mode()
        .map(|mode| (mode.size.w.max(0) as u64).saturating_mul(mode.size.h.max(0) as u64))
        .unwrap_or(u64::MAX);
    store_damage(rendered.damage.map(|rects| rects.as_slice()), output_area);

    // Frame callbacks even when the tracker skips, so a commit is not stalled.
    // Presentation feedback is best-effort for headless and winit. DRM does not
    // call draw_frame, so it does not double-send.
    present_feedback(state, &surfaces);

    // The lut is applied after readback, so it is not element damage. One extra
    // read of the already-drawn framebuffer picks up a new ramp. No ramp (or a
    // near-1.0 gain) keeps the old early return.
    let night = effective_night(crate::protocols::gamma::night_lut());
    let retint = applied_night_differs(night);
    if rendered.damage.is_none() && !retint {
        return Ok(None);
    }

    if rendered.damage.is_some() {
        renderer
            .wait(&rendered.sync)
            .map_err(|err| err.to_string())?;
    }

    let mode = state
        .output
        .current_mode()
        .ok_or_else(|| "output has no mode".to_string())?;
    let region = Rectangle::<i32, BufferCoord>::from_size((mode.size.w, mode.size.h).into());
    let mapping = renderer
        .copy_framebuffer(framebuffer, region, Fourcc::Abgr8888)
        .map_err(|err| err.to_string())?;
    let bytes = renderer
        .map_texture(&mapping)
        .map_err(|err| err.to_string())?;
    let width = mapping.width();
    let height = mapping.height();
    if width == 0 || height == 0 {
        return Err("readback is empty".into());
    }
    let stride = bytes.len() / height as usize;
    let format = TextureMapping::format(&mapping);
    if !matches!(
        format,
        Fourcc::Abgr8888 | Fourcc::Xbgr8888 | Fourcc::Argb8888 | Fourcc::Xrgb8888
    ) {
        tracing::warn!("readback format {format} copied as RGBA");
    }
    // `GlesMapping::flipped()` is true, but an offscreen renderbuffer readback
    // already has Wayland's top row in row 0. Reversing it swaps the status bar
    // and the gesture bar (checked by shots/01-layers.png).
    let mut rgba = pack_rgba(bytes, width, height, stride, false, format);
    if let Some(lut) = night {
        tint_rgba(&mut rgba, lut);
    }
    // After the night multiply so the chevron keeps its design color.
    crate::input::paint_nav_hint(&mut rgba, width, height, output_scale);
    remember_night(night);
    Ok(Some(FramePixels {
        width,
        height,
        rgba,
    }))
}

/// `None` when there is no ramp or every channel is about 65535 (gain 1.0).
fn effective_night(lut: Option<[u16; 3]>) -> Option<[u16; 3]> {
    lut.filter(|channels| channels.iter().any(|value| *value < NIGHT_IDENTITY))
}

fn applied_night_differs(night: Option<[u16; 3]>) -> bool {
    let applied = APPLIED_NIGHT.lock().unwrap_or_else(|err| err.into_inner());
    *applied != night
}

fn remember_night(night: Option<[u16; 3]>) {
    *APPLIED_NIGHT.lock().unwrap_or_else(|err| err.into_inner()) = night;
}

/// Scale RGB by `lut / 65535`. Alpha is left alone.
fn tint_rgba(rgba: &mut [u8], lut: [u16; 3]) {
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[0] = scale_channel(pixel[0], lut[0]);
        pixel[1] = scale_channel(pixel[1], lut[1]);
        pixel[2] = scale_channel(pixel[2], lut[2]);
    }
}

fn scale_channel(value: u8, gain: u16) -> u8 {
    let scaled = u32::from(value) * u32::from(gain) / 65535;
    scaled.min(255) as u8
}

pub fn write_png(frame: &FramePixels, path: &Path) -> Result<(), String> {
    let expected = frame.width as usize * frame.height as usize * 4;
    if frame.rgba.len() != expected {
        return Err(format!("rgba len {} != {expected}", frame.rgba.len()));
    }
    let image = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(
        frame.width,
        frame.height,
        frame.rgba.clone(),
    )
    .ok_or_else(|| "png buffer".to_string())?;
    image.save(path).map_err(|err| err.to_string())
}

/// Сумма площадей. Пересечения не вычитаются (верхняя оценка).
pub fn damage_px(rects: &[Rectangle<i32, Physical>]) -> u64 {
    let mut sum = 0u64;
    for rect in rects {
        if rect.size.w <= 0 || rect.size.h <= 0 {
            continue;
        }
        sum = sum.saturating_add((rect.size.w as u64).saturating_mul(rect.size.h as u64));
    }
    sum
}

fn store_damage(rects: Option<&[Rectangle<i32, Physical>]>, output_area: u64) {
    let px = rects.map(|rects| damage_px(rects).min(output_area)).unwrap_or(0);
    LAST_DAMAGE_PX.store(px, Ordering::Relaxed);
}

fn present_feedback(state: &N9State, surfaces: &[WlSurface]) {
    let time = state.clock.now();
    for surface in surfaces {
        // Замороженному клиенту (n9-appd) ничего не шлём: переполнит буфер сокета.
        if crate::quiet::surface_quiet(surface) {
            continue;
        }
        send_frames_surface_tree(
            surface,
            &state.output,
            time,
            Some(Duration::ZERO),
            |_, _| Some(state.output.clone()),
        );
    }

    let mut feedback = OutputPresentationFeedback::new(&state.output);
    for surface in surfaces {
        if crate::quiet::surface_quiet(surface) {
            continue;
        }
        take_presentation_feedback_surface_tree(
            surface,
            &mut feedback,
            |_, _| Some(state.output.clone()),
            |_, _| wp_presentation_feedback::Kind::empty(),
        );
    }
    let refresh = state
        .output
        .current_mode()
        .map(|mode| Duration::from_secs_f64(1_000.0 / mode.refresh as f64))
        .unwrap_or(Duration::from_nanos(16_666_667));
    let seq = PRESENT_SEQ.fetch_add(1, Ordering::Relaxed);
    feedback.presented(
        time,
        Refresh::fixed(refresh),
        seq,
        wp_presentation_feedback::Kind::Vsync,
    );
}

/// DRM fourcc little-endian: Abgr8888 is memory R,G,B,A. Argb8888 / Xrgb8888 are B,G,R,A/X.
///
/// `flipped` means row 0 of `bytes` is the bottom of the image. Headless GLES
/// passes `false`: that readback is already top-down.
fn pack_rgba(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    flipped: bool,
    format: Fourcc,
) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let row = width.saturating_mul(4);
    let mut rgba = vec![0u8; row * height];
    if height == 0 || stride < row {
        return rgba;
    }
    for y in 0..height {
        let src_y = if flipped { height - 1 - y } else { y };
        let src = src_y * stride;
        if src + row > bytes.len() {
            break;
        }
        let dst = y * row;
        match format {
            Fourcc::Argb8888 | Fourcc::Xrgb8888 => {
                let opaque = matches!(format, Fourcc::Xrgb8888);
                for x in 0..width {
                    let s = src + x * 4;
                    let d = dst + x * 4;
                    rgba[d] = bytes[s + 2];
                    rgba[d + 1] = bytes[s + 1];
                    rgba[d + 2] = bytes[s];
                    rgba[d + 3] = if opaque { 255 } else { bytes[s + 3] };
                }
            }
            Fourcc::Xbgr8888 => {
                for x in 0..width {
                    let s = src + x * 4;
                    let d = dst + x * 4;
                    rgba[d] = bytes[s];
                    rgba[d + 1] = bytes[s + 1];
                    rgba[d + 2] = bytes[s + 2];
                    rgba[d + 3] = 255;
                }
            }
            _ => rgba[dst..dst + row].copy_from_slice(&bytes[src..src + row]),
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::{damage_px, effective_night, pack_rgba, store_damage, tint_rgba, LAST_DAMAGE_PX};
    use smithay::{
        backend::allocator::Fourcc,
        utils::{Physical, Rectangle},
    };
    use std::sync::atomic::Ordering;

    #[test]
    fn damage_px_sums_rects_and_clamps_to_output() {
        let small = [
            Rectangle::<i32, Physical>::from_size((4, 5).into()),
            Rectangle::<i32, Physical>::from_size((2, 3).into()),
        ];
        assert_eq!(damage_px(&small), 4 * 5 + 2 * 3);
        let overlap = [
            Rectangle::<i32, Physical>::from_size((10, 10).into()),
            Rectangle::<i32, Physical>::from_size((10, 10).into()),
        ];
        assert_eq!(damage_px(&overlap), 200);
        store_damage(Some(&overlap), 150);
        assert_eq!(LAST_DAMAGE_PX.load(Ordering::Relaxed), 150);
        store_damage(None, 150);
        assert_eq!(LAST_DAMAGE_PX.load(Ordering::Relaxed), 0);
        let full = [Rectangle::<i32, Physical>::from_size((1080, 2244).into())];
        let area = 1080u64 * 2244;
        store_damage(Some(&full), area);
        assert_eq!(LAST_DAMAGE_PX.load(Ordering::Relaxed), area);
    }

    #[test]
    fn top_row_stays_when_readback_is_not_flipped() {
        // 1×2 Abgr8888: row 0 red, row 1 blue.
        let bytes = [255, 0, 0, 255, 0, 0, 255, 255];
        let rgba = pack_rgba(&bytes, 1, 2, 4, false, Fourcc::Abgr8888);
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 0, 255, 255]);
    }

    #[test]
    fn night_tint_scales_rgb_and_keeps_alpha() {
        // Middle of a 256-long linear 0..65535 ramp is 128 * 65535 / 255.
        let mut pixel = [17, 19, 24, 255];
        tint_rgba(&mut pixel, [32896, 32896, 0]);
        assert_eq!(pixel, [8, 9, 0, 255]);
    }

    #[test]
    fn near_full_scale_is_identity() {
        assert!(effective_night(None).is_none());
        assert!(effective_night(Some([65535, 65535, 65535])).is_none());
        assert!(effective_night(Some([65000, 65000, 65000])).is_none());
        assert_eq!(
            effective_night(Some([65000, 65000, 64999])),
            Some([65000, 65000, 64999])
        );
    }
}
