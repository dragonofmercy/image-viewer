//! Zoom and pan math of the image view (`ScrollViewer` semantics of 1.x). Sizes are in the caller's view units (physical px for a bitmap, logical px for a scalable picture), every function is total.
//! `View.offset_*` is the scroll offset: the image is centered on an axis where it is smaller than the view, and the offset is then 0.

use viewer_core::format::round_to_ten;

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub zoom: f32,
    pub offset_x: f32,
    pub offset_y: f32,
}

type Size = (f32, f32);

fn is_empty(image: (u32, u32), view: Size) -> bool {
    image.0 == 0 || image.1 == 0 || view.0.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || view.1.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
}

/// 1.0 unless the image exceeds the view, then the smaller ratio; with `upscale` the smaller ratio even above 1. 1.0 as well for an empty image or view.
pub fn fit_zoom(image: (u32, u32), view: Size, upscale: bool) -> f32 {
    if is_empty(image, view) {
        return 1.0;
    }
    let (iw, ih) = (image.0 as f32, image.1 as f32);
    if upscale || iw > view.0 || ih > view.1 { (view.1 / ih).min(view.0 / iw) } else { 1.0 }
}

/// The view minus a band at the bottom (the cropper panel): fit, clamp and placement then work in the area above it.
pub fn inset(view: Size, bottom: f32) -> Size {
    // A view too short for the band ignores it: a zero-height area would make `fit_zoom` give up and show the image at 100%.
    if view.1 > bottom { (view.0, view.1 - bottom) } else { view }
}

/// `area` shrunk by `fraction` of its size on each side: the shrunk size and its top-left corner in `area`.
pub fn margin(area: Size, fraction: f32) -> (Size, Size) {
    let (mx, my) = (area.0 * fraction, area.1 * fraction);
    ((area.0 - 2.0 * mx, area.1 - 2.0 * my), (mx, my))
}

/// The fit zoom may be below `MIN_ZOOM` for a huge image: it must stay reachable.
fn min_zoom(image: (u32, u32), view: Size) -> f32 {
    MIN_ZOOM.min(fit_zoom(image, view, false))
}

/// Highest zoom: fixed for a bitmap, ten times the enlarged fit for a scalable image (a 16 px icon must still reach a useful size).
pub fn max_zoom(image: (u32, u32), view: Size, scalable: bool) -> f32 {
    if scalable { MAX_ZOOM.max(10.0 * fit_zoom(image, view, true)) } else { MAX_ZOOM }
}

fn content(zoom: f32, image: (u32, u32)) -> Size {
    (image.0 as f32 * zoom, image.1 as f32 * zoom)
}

fn clamp_offset(offset: f32, content: f32, view: f32) -> f32 {
    let max = (content - view).max(0.0);
    if offset.is_finite() { offset.clamp(0.0, max) } else { 0.0 }
}

/// Leading gap of the content on one axis (centering).
fn lead(content: f32, view: f32) -> f32 {
    ((view - content) / 2.0).max(0.0)
}

pub fn clamp(v: View, image: (u32, u32), view: Size, max: f32) -> View {
    let zoom = if v.zoom.is_finite() { v.zoom.clamp(min_zoom(image, view), max) } else { 1.0 };
    let (cw, ch) = content(zoom, image);
    View {
        zoom,
        offset_x: clamp_offset(v.offset_x, cw, view.0),
        offset_y: clamp_offset(v.offset_y, ch, view.1),
    }
}

/// Zooms to `new_zoom` keeping the image pixel under `anchor` (view coordinates) fixed. Returns the clamped `v` when the zoom does not change.
fn zoom_at(v: View, new_zoom: f32, anchor: Size, image: (u32, u32), view: Size, max: f32) -> View {
    let v = clamp(v, image, view, max);
    let nz = if new_zoom.is_finite() { new_zoom.clamp(min_zoom(image, view), max) } else { v.zoom };
    if nz == v.zoom || is_empty(image, view) {
        return v;
    }
    let axis = |offset: f32, size: u32, a: f32, view: f32| {
        let (old, new) = (size as f32 * v.zoom, size as f32 * nz);
        let pixel = (offset + a - lead(old, view)) / v.zoom;
        pixel * nz - (a - lead(new, view))
    };
    clamp(
        View {
            zoom: nz,
            offset_x: axis(v.offset_x, image.0, anchor.0, view.0),
            offset_y: axis(v.offset_y, image.1, anchor.1, view.1),
        },
        image,
        view,
        max,
    )
}

/// Wheel zoom: factor `1.1^(delta/120)`, anchored on the cursor.
pub fn wheel(v: View, delta: i32, cursor: Size, image: (u32, u32), view: Size, max: f32) -> View {
    let factor = 1.1f64.powf(f64::from(delta) / 120.0) as f32;
    zoom_at(v, v.zoom * factor, cursor, image, view, max)
}

/// Button zoom (`Context.Zoom` in 1.x), anchored on the view center.
pub fn step(v: View, factor: f32, image: (u32, u32), view: Size, max: f32) -> View {
    let zoom = round_to_ten(f64::from(v.zoom + factor) * 100.0) / 100.0;
    zoom_at(v, zoom, (view.0 / 2.0, view.1 / 2.0), image, view, max)
}

/// Drag by the pointer movement (dx, dy): the image follows the pointer.
pub fn pan(v: View, dx: f32, dy: f32, image: (u32, u32), view: Size, max: f32) -> View {
    clamp(
        View {
            offset_x: v.offset_x - dx,
            offset_y: v.offset_y - dy,
            ..v
        },
        image,
        view,
        max,
    )
}

/// Image rectangle (x, y, w, h) in view pixels.
pub fn image_rect(v: View, image: (u32, u32), view: Size) -> (f32, f32, f32, f32) {
    let (w, h) = content(v.zoom, image);
    let pos = |content: f32, view: f32, offset: f32| if content < view { (view - content) / 2.0 } else { -offset };
    (pos(w, view.0, v.offset_x), pos(h, view.1, v.offset_y), w, h)
}

/// True when the zoom is the fit zoom (the 100% button then shows instead of the adjust button).
pub fn is_fit(v: &View, image: (u32, u32), view: Size) -> bool {
    (v.zoom - fit_zoom(image, view, false)).abs() < 0.0005
}

/// Zoom `zoom` centered in the view (offsets of the centered scroll position).
pub fn centered(zoom: f32, image: (u32, u32), view: Size, max: f32) -> View {
    let (cw, ch) = content(zoom, image);
    clamp(
        View {
            zoom,
            offset_x: (cw - view.0) / 2.0,
            offset_y: (ch - view.1) / 2.0,
        },
        image,
        view,
        max,
    )
}

/// The part of the image inside the view, in image units (x, y, w, h); None when nothing shows or the zoom is not positive.
pub fn visible_part(v: View, image: (u32, u32), view: Size) -> Option<(f32, f32, f32, f32)> {
    if is_empty(image, view) || v.zoom.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let (rx, ry, _, _) = image_rect(v, image, view);
    let axis = |pos: f32, size: u32, view: f32| {
        let (from, to) = ((-pos).max(0.0) / v.zoom, ((view - pos) / v.zoom).min(size as f32));
        (to > from).then_some((from, to - from))
    };
    let (x, w) = axis(rx, image.0, view.0)?;
    let (y, h) = axis(ry, image.1, view.1)?;
    Some((x, y, w, h))
}

/// Where `part` (image units) lands in view pixels, placed like `image_rect`.
pub fn part_rect(v: View, image: (u32, u32), view: Size, part: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    let (rx, ry, _, _) = image_rect(v, image, view);
    (rx + part.0 * v.zoom, ry + part.1 * v.zoom, part.2 * v.zoom, part.3 * v.zoom)
}

/// Index of the smallest pyramid level (scale 1, 1/2, 1/4...) whose scale is >= the on-screen scale; 0 when zoomed in.
pub fn level_for(zoom_times_scale: f32, levels: usize) -> usize {
    let last = levels.saturating_sub(1);
    if zoom_times_scale.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return last;
    }
    let mut level = 0;
    while level < last && 0.5f32.powi(level as i32 + 1) >= zoom_times_scale {
        level += 1;
    }
    level
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Size = (800.0, 600.0);

    fn view(zoom: f32, x: f32, y: f32) -> View {
        View { zoom, offset_x: x, offset_y: y }
    }

    #[test]
    fn fit_zoom_cases() {
        assert_eq!(fit_zoom((100, 100), VIEW, false), 1.0);
        assert_eq!(fit_zoom((1600, 600), VIEW, false), 0.5);
        assert_eq!(fit_zoom((400, 1200), VIEW, false), 0.5);
        assert_eq!(fit_zoom((1600, 1200), (0.0, 0.0), false), 1.0);
        assert_eq!(fit_zoom((0, 0), VIEW, false), 1.0);
    }

    #[test]
    fn wheel_keeps_pixel_under_cursor() {
        let image = (4000, 3000);
        let v = view(1.0, 500.0, 400.0);
        let cursor = (300.0, 200.0);
        let (x0, y0, _, _) = image_rect(v, image, VIEW);
        let pixel = ((cursor.0 - x0) / v.zoom, (cursor.1 - y0) / v.zoom);
        for delta in [120, -120, 240, -60] {
            let n = wheel(v, delta, cursor, image, VIEW, MAX_ZOOM);
            assert_ne!(n.zoom, v.zoom);
            let (x1, y1, _, _) = image_rect(n, image, VIEW);
            assert!((x1 + pixel.0 * n.zoom - cursor.0).abs() < 0.5, "x delta {delta}");
            assert!((y1 + pixel.1 * n.zoom - cursor.1).abs() < 0.5, "y delta {delta}");
        }
    }

    #[test]
    fn wheel_at_limits_is_identity() {
        let image = (4000, 3000);
        let max = view(MAX_ZOOM, 1000.0, 700.0);
        assert_eq!(wheel(max, 120, (10.0, 10.0), image, VIEW, MAX_ZOOM), max);
        let min = view(MIN_ZOOM, 0.0, 0.0);
        assert_eq!(wheel(min, -120, (10.0, 10.0), image, VIEW, MAX_ZOOM), min);
    }

    #[test]
    fn wheel_on_small_image_stays_centered_and_finite() {
        let image = (100, 100);
        for delta in [120, -120, 1200] {
            let n = wheel(view(1.0, 0.0, 0.0), delta, (700.0, 50.0), image, VIEW, MAX_ZOOM);
            assert_eq!((n.offset_x, n.offset_y), (0.0, 0.0));
            assert!(n.zoom.is_finite());
        }
        let n = wheel(view(1.0, 0.0, 0.0), 120, (1.0, 1.0), image, (0.0, 0.0), MAX_ZOOM);
        assert!(n.zoom.is_finite() && n.offset_x.is_finite() && n.offset_y.is_finite());
    }

    #[test]
    fn pan_clamps_every_edge() {
        let image = (1600, 1200);
        let v = view(1.0, 100.0, 100.0);
        assert_eq!(pan(v, 1000.0, 1000.0, image, VIEW, MAX_ZOOM), view(1.0, 0.0, 0.0));
        let n = pan(v, -5000.0, -5000.0, image, VIEW, MAX_ZOOM);
        assert_eq!((n.offset_x, n.offset_y), (800.0, 600.0));
        let n = pan(v, 30.0, -20.0, image, VIEW, MAX_ZOOM);
        assert_eq!((n.offset_x, n.offset_y), (70.0, 120.0));
    }

    #[test]
    fn step_matches_csharp() {
        let image = (100, 100);
        // RoundToTen((0.33 + 0.1) * 100) / 100
        assert_eq!(step(view(0.33, 0.0, 0.0), 0.1, image, VIEW, MAX_ZOOM).zoom, 0.4);
        assert_eq!(step(view(1.0, 0.0, 0.0), 0.1, image, VIEW, MAX_ZOOM).zoom, 1.1);
        assert_eq!(step(view(MIN_ZOOM, 0.0, 0.0), -0.1, image, VIEW, MAX_ZOOM).zoom, MIN_ZOOM);
    }

    #[test]
    fn level_for_cases() {
        assert_eq!(level_for(0.3, 4), 1);
        assert_eq!(level_for(1.0, 4), 0);
        assert_eq!(level_for(3.0, 4), 0);
        assert_eq!(level_for(0.01, 3), 2);
        assert_eq!(level_for(0.0, 3), 2);
        assert_eq!(level_for(0.5, 3), 1);
        assert_eq!(level_for(0.3, 0), 0);
    }

    #[test]
    fn is_fit_and_centered() {
        let image = (1600, 1200);
        assert!(is_fit(&view(0.5, 0.0, 0.0), image, VIEW));
        assert!(!is_fit(&view(1.0, 0.0, 0.0), image, VIEW));
        assert_eq!(centered(1.0, image, VIEW, MAX_ZOOM), view(1.0, 400.0, 300.0));
    }

    #[test]
    fn wheel_crossing_from_smaller_to_larger_keeps_pixel() {
        let image = (700, 500);
        let v = view(1.0, 0.0, 0.0);
        let cursor = (500.0, 300.0);
        let (x0, y0, w0, h0) = image_rect(v, image, VIEW);
        assert!(w0 < VIEW.0 && h0 < VIEW.1);
        let pixel = ((cursor.0 - x0) / v.zoom, (cursor.1 - y0) / v.zoom);
        let n = wheel(v, 360, cursor, image, VIEW, MAX_ZOOM);
        let (x1, y1, w1, h1) = image_rect(n, image, VIEW);
        assert!(w1 > VIEW.0 && h1 > VIEW.1);
        assert!((x1 + pixel.0 * n.zoom - cursor.0).abs() < 0.5);
        assert!((y1 + pixel.1 * n.zoom - cursor.1).abs() < 0.5);
    }

    #[test]
    fn bottom_inset_fits_and_centers_above_it() {
        let image = (1000, 1000);
        let area = inset((1000.0, 800.0), 84.0);
        assert_eq!(area, (1000.0, 716.0));
        let zoom = fit_zoom(image, area, false);
        assert_eq!(zoom, 0.716);
        let (x, y, w, h) = image_rect(View { zoom, offset_x: 0.0, offset_y: 0.0 }, image, area);
        assert_eq!((x, y, w, h), (142.0, 0.0, 716.0, 716.0));
        // A small image is centered in the reduced area, not in the whole view.
        assert_eq!(image_rect(view(1.0, 0.0, 0.0), (100, 100), area).1, 308.0);
        assert_eq!(inset((1000.0, 50.0), 84.0), (1000.0, 50.0));
        assert_eq!(inset((1000.0, 84.0), 84.0), (1000.0, 84.0));
        assert_eq!(fit_zoom(image, inset((1000.0, 50.0), 84.0), false), 0.05);
    }

    #[test]
    fn wheel_near_an_edge_clamps() {
        let image = (4000, 3000);
        let n = wheel(view(1.0, 0.0, 0.0), -120, (700.0, 500.0), image, VIEW, MAX_ZOOM);
        assert!(n.zoom < 1.0);
        assert_eq!((n.offset_x, n.offset_y), (0.0, 0.0));
        let far = view(1.0, 3200.0, 2400.0);
        let n = wheel(far, -120, (10.0, 10.0), image, VIEW, MAX_ZOOM);
        assert!(n.offset_x <= image.0 as f32 * n.zoom - VIEW.0 && n.offset_y <= image.1 as f32 * n.zoom - VIEW.1);
        assert!(n.offset_x.is_finite() && n.offset_y.is_finite());
    }

    #[test]
    fn fit_zoom_upscale() {
        assert_eq!(fit_zoom((100, 100), VIEW, true), 6.0);
        assert_eq!(fit_zoom((1600, 600), VIEW, true), 0.5);
        assert_eq!(fit_zoom((100, 100), VIEW, false), 1.0);
        assert_eq!(fit_zoom((0, 0), VIEW, true), 1.0);
    }

    #[test]
    fn scalable_max_counts_from_the_fit() {
        assert_eq!(max_zoom((16, 16), VIEW, true), 375.0); // fit 37.5
        assert_eq!(max_zoom((4000, 4000), VIEW, true), MAX_ZOOM);
        assert_eq!(max_zoom((16, 16), VIEW, false), MAX_ZOOM);
        assert_eq!(clamp(view(1000.0, 0.0, 0.0), (16, 16), VIEW, 375.0).zoom, 375.0);
    }

    #[test]
    fn visible_part_of_a_centered_image_is_all_of_it() {
        let v = view(1.0, 0.0, 0.0);
        let part = visible_part(v, (100, 50), VIEW).unwrap();
        assert_eq!(part, (0.0, 0.0, 100.0, 50.0));
        assert_eq!(part_rect(v, (100, 50), VIEW, part), image_rect(v, (100, 50), VIEW));
    }

    #[test]
    fn visible_part_of_a_scrolled_image() {
        let v = view(2.0, 200.0, 100.0); // 4000x3000 image px on screen for a 2000x1500 image
        let part = visible_part(v, (2000, 1500), VIEW).unwrap();
        assert_eq!(part, (100.0, 50.0, 400.0, 300.0));
        assert_eq!(part_rect(v, (2000, 1500), VIEW, part), (0.0, 0.0, 800.0, 600.0));
        assert!(visible_part(v, (2000, 1500), (0.0, 0.0)).is_none());
    }

    #[test]
    fn visible_part_of_a_thin_image() {
        assert!(visible_part(view(0.2, 0.0, 0.0), (4000, 10), VIEW).is_some_and(|p| p.2 > 0.0 && p.3 > 0.0));
    }

    #[test]
    fn margin_shrinks_each_side_and_centers() {
        assert_eq!(margin((1000.0, 600.0), 0.15), ((700.0, 420.0), (150.0, 90.0)));
        assert_eq!(margin((1000.0, 600.0), 0.0), ((1000.0, 600.0), (0.0, 0.0)));
        // The image then fits the shrunk area, so there is room around it in the area.
        let (inner, _) = margin((1000.0, 600.0), 0.15);
        assert_eq!(fit_zoom((2000, 600), inner, false), 0.35);
    }
}
