//! Selection math of the inline cropper. Everything is in image pixels; every function is total and its result lies inside the bounds
//! (the image for `full` and `apply_ratio`), at least 1x1.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sel {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Where the selection may go, in image pixels: the image and the room around it. Always taken as containing the image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Bounds {
    pub fn image(image: (u32, u32)) -> Self {
        let (w, h) = dims(image);
        Self { x0: 0.0, y0: 0.0, x1: w, y1: h }
    }

    /// Unioned with the image rect (NaN sides fall back to it), so no range below can be invalid.
    fn around(self, image: (u32, u32)) -> Self {
        let (w, h) = dims(image);
        Self {
            x0: self.x0.min(0.0),
            y0: self.y0.min(0.0),
            x1: self.x1.max(w),
            y1: self.y1.max(h),
        }
    }

    /// Up to a hundredth of a pixel: with fractional bounds, `x0 + w` can land a few ulps past `x1` on large images.
    fn contains(self, s: Sel) -> bool {
        const E: f32 = 0.01;
        s.w >= 1.0 && s.h >= 1.0 && s.x >= self.x0 - E && s.y >= self.y0 - E && s.x + s.w <= self.x1 + E && s.y + s.h <= self.y1 + E
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
    Move,
}

/// `CropperAspectRatios` of 1.x, same order: label (a `Tr` key for the first two) and ratio (width / height), with the 1.x sentinels
/// 0 for free and -1 for the image's own ratio.
pub const RATIOS: [(&str, f32); 6] = [("TRANSFORM_CROP_FREE", 0.0), ("TRANSFORM_CROP_SAME", -1.0), ("1:1", 1.0), ("16:9", 16.0 / 9.0), ("16:10", 16.0 / 10.0), ("4:3", 4.0 / 3.0)];

/// Ratio of entry `index` of `RATIOS`: None for free (and an unknown index).
pub fn ratio(index: usize, image: (u32, u32)) -> Option<f32> {
    let (w, h) = dims(image);
    match RATIOS.get(index)?.1 {
        0.0 => None,
        -1.0 => Some(w / h),
        r => Some(r),
    }
}

/// Image size as floats, at least 1x1 so every range below is valid.
fn dims(image: (u32, u32)) -> (f32, f32) {
    (image.0.max(1) as f32, image.1.max(1) as f32)
}

/// `v` limited to `lo..=hi`; `lo` wins when float rounding leaves `hi < lo` (`f32::clamp` would panic).
fn between(v: f32, lo: f32, hi: f32) -> f32 {
    v.min(hi).max(lo)
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Clamps `s` inside `b`, at least 1x1.
fn fit(s: Sel, b: Bounds) -> Sel {
    let (w, h) = (between(finite(s.w), 1.0, b.x1 - b.x0), between(finite(s.h), 1.0, b.y1 - b.y0));
    Sel {
        x: between(finite(s.x), b.x0, b.x1 - w),
        y: between(finite(s.y), b.y0, b.y1 - h),
        w,
        h,
    }
}

pub fn full(image: (u32, u32)) -> Sel {
    let (w, h) = dims(image);
    Sel { x: 0.0, y: 0.0, w, h }
}

/// Moving side of a handle on each axis: -1 the low edge (left, top), 1 the high edge, 0 none.
fn sides(handle: Handle) -> (i8, i8) {
    match handle {
        Handle::N => (0, -1),
        Handle::S => (0, 1),
        Handle::E => (1, 0),
        Handle::W => (-1, 0),
        Handle::NE => (1, -1),
        Handle::NW => (-1, -1),
        Handle::SE => (1, 1),
        Handle::SW => (-1, 1),
        Handle::Move => (0, 0),
    }
}

/// One axis of a free resize: the moving edge stops at the bounds and 1px before the opposite edge. Returns (start, length).
fn free_axis(pos: f32, len: f32, side: i8, d: f32, lo: f32, hi: f32) -> (f32, f32) {
    let end = pos + len;
    match side {
        -1 => {
            let pos = between(pos + d, lo, end - 1.0);
            (pos, end - pos)
        }
        1 => (pos, between(end + d, pos + 1.0, hi) - pos),
        _ => (pos, len),
    }
}

/// Start of a length `len` anchored on the fixed edge of `start..start + old`: the low edge stays when the high one moves, and back.
fn anchored(start: f32, old: f32, len: f32, side: i8) -> f32 {
    if side > 0 { start } else { start + old - len }
}

/// Room for the selection from its fixed edge to the bound on the moving side.
fn room(start: f32, len: f32, side: i8, lo: f32, hi: f32) -> f32 {
    if side > 0 { hi - start } else { start + len - lo }
}

/// Offset that brings `edge` onto the nearest image edge (0 or `limit`) within `snap`, if any.
fn pull(edge: f32, limit: f32, snap: f32) -> Option<f32> {
    [-edge, limit - edge].into_iter().filter(|d| d.abs() <= snap).min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

fn valid_ratio(ratio: Option<f32>) -> Option<f32> {
    ratio.filter(|r| r.is_finite() && *r > 0.0)
}

/// Drags `handle` by (dx, dy) image pixels from the selection `start` had when the drag began, inside `bounds`. A moving edge
/// within `snap` image pixels of an image edge lands on it (0 disables).
#[allow(clippy::too_many_arguments)] // plain values like the rest of the module; a struct would only move the list
pub fn drag(start: Sel, handle: Handle, dx: f32, dy: f32, ratio: Option<f32>, image: (u32, u32), bounds: Bounds, snap: f32) -> Sel {
    let b = bounds.around(image);
    let ratio = valid_ratio(ratio);
    let sel = resize(fit(start, b), handle, finite(dx), finite(dy), ratio, b);
    if finite(snap) > 0.0 { snapped(sel, handle, ratio, image, b, snap) } else { sel }
}

fn resize(s: Sel, handle: Handle, dx: f32, dy: f32, ratio: Option<f32>, b: Bounds) -> Sel {
    let (sx, sy) = sides(handle);
    if handle == Handle::Move {
        return fit(Sel { x: s.x + dx, y: s.y + dy, ..s }, b);
    }
    let Some(r) = ratio else {
        let (x, w) = free_axis(s.x, s.w, sx, dx, b.x0, b.x1);
        let (y, h) = free_axis(s.y, s.h, sy, dy, b.y0, b.y1);
        return fit(Sel { x, y, w, h }, b);
    };
    let (bw, bh) = (b.x1 - b.x0, b.y1 - b.y0);
    // Smallest width that keeps both sides at least 1px.
    let min_w = r.max(1.0);
    let sel = if sx != 0 && sy != 0 {
        // Corner: the axis dragged further (in ratio terms) drives the size, the opposite corner stays.
        let w = if dx.abs() >= dy.abs() * r { s.w + f32::from(sx) * dx } else { (s.h + f32::from(sy) * dy) * r };
        let w = w.max(min_w).min(room(s.x, s.w, sx, b.x0, b.x1).min(room(s.y, s.h, sy, b.y0, b.y1) * r));
        let h = w / r;
        Sel {
            x: anchored(s.x, s.w, w, sx),
            y: anchored(s.y, s.h, h, sy),
            w,
            h,
        }
    } else if sx != 0 {
        // Left or right edge: the opposite edge stays, the height follows centered on the selection.
        let w = (s.w + f32::from(sx) * dx).max(min_w).min(room(s.x, s.w, sx, b.x0, b.x1).min(bh * r));
        let h = (w / r).min(bh);
        let y = between(s.y + (s.h - h) / 2.0, b.y0, b.y1 - h);
        Sel { x: anchored(s.x, s.w, w, sx), y, w, h }
    } else {
        let h = (s.h + f32::from(sy) * dy).max(min_w / r).min(room(s.y, s.h, sy, b.y0, b.y1).min(bw / r));
        let w = (h * r).min(bw);
        let x = between(s.x + (s.w - w) / 2.0, b.x0, b.x1 - w);
        Sel { x, y: anchored(s.y, s.h, h, sy), w, h }
    };
    fit(sel, b)
}

/// `s` with its moving edges pulled onto the image edges within `snap`. With a ratio, each moving axis is tried as the driving one
/// (the other follows) and the nearest snap wins; a candidate that leaves `b` is dropped.
fn snapped(s: Sel, handle: Handle, ratio: Option<f32>, image: (u32, u32), b: Bounds, snap: f32) -> Sel {
    let (iw, ih) = dims(image);
    let (sx, sy) = sides(handle);
    if handle == Handle::Move {
        // Either edge of an axis may snap; the size stays.
        let nearest = |pos: f32, len: f32, limit: f32| pull(pos, limit, snap).into_iter().chain(pull(pos + len, limit, snap)).min_by(|a, c| a.abs().total_cmp(&c.abs()));
        let mut out = s;
        if let Some(d) = nearest(s.x, s.w, iw).filter(|d| b.contains(Sel { x: s.x + d, ..s })) {
            out.x += d;
        }
        if let Some(d) = nearest(s.y, s.h, ih).filter(|d| b.contains(Sel { y: s.y + d, ..s })) {
            out.y += d;
        }
        return out;
    }
    // Offset of the moving edge of an axis onto an image edge, and the axis (start, length) after it.
    let axis = |pos: f32, len: f32, side: i8, limit: f32| {
        let d = match side {
            0 => None,
            -1 => pull(pos, limit, snap),
            _ => pull(pos + len, limit, snap),
        }?;
        Some((d, if side < 0 { (pos + d, len - d) } else { (pos, len + d) }))
    };
    let Some(r) = ratio else {
        let mut out = s;
        if let Some((_, (x, w))) = axis(s.x, s.w, sx, iw).filter(|(_, (x, w))| b.contains(Sel { x: *x, w: *w, ..s })) {
            (out.x, out.w) = (x, w);
        }
        if let Some((_, (y, h))) = axis(s.y, s.h, sy, ih).filter(|(_, (y, h))| b.contains(Sel { y: *y, h: *h, ..out })) {
            (out.y, out.h) = (y, h);
        }
        return out;
    };
    // The other axis follows: anchored on its fixed edge for a corner, centered for an edge handle.
    let follow = |pos: f32, old: f32, len: f32, side: i8| if side != 0 { anchored(pos, old, len, side) } else { pos + (old - len) / 2.0 };
    let by_x = axis(s.x, s.w, sx, iw).map(|(d, (x, w))| (d.abs(), Sel { x, y: follow(s.y, s.h, w / r, sy), w, h: w / r }));
    let by_y = axis(s.y, s.h, sy, ih).map(|(d, (y, h))| (d.abs(), Sel { x: follow(s.x, s.w, h * r, sx), y, w: h * r, h }));
    by_x.into_iter().chain(by_y).filter(|(_, c)| b.contains(*c)).min_by(|a, c| a.0.total_cmp(&c.0)).map_or(s, |c| c.1)
}

/// The largest selection of `ratio` inside the image, centered on `sel` (shifted back inside the image). Free keeps `sel`.
pub fn apply_ratio(sel: Sel, ratio: Option<f32>, image: (u32, u32)) -> Sel {
    let b = Bounds::image(image);
    let s = fit(sel, b);
    let Some(r) = valid_ratio(ratio) else { return s };
    let (iw, ih) = dims(image);
    let w = iw.min(ih * r);
    let h = w / r;
    fit(
        Sel {
            x: s.x + (s.w - w) / 2.0,
            y: s.y + (s.h - h) / 2.0,
            w,
            h,
        },
        b,
    )
}

/// The selection as whole pixels (x, y, width, height) relative to the image: rounded, inside `bounds` (up to the rounding of
/// fractional bounds), at least 1x1.
pub fn to_pixels(sel: Sel, bounds: Bounds) -> (i32, i32, u32, u32) {
    let b = bounds.around((1, 1));
    let s = fit(sel, b);
    let axis = |pos: f32, len: f32, lo: f32, hi: f32| {
        // Round the length, not the far end, so equal sides stay equal.
        let len = between(len.round(), 1.0, (hi - lo).floor());
        let start = between(pos.round(), lo, hi - len).round();
        (start as i32, len as u32)
    };
    let (x, w) = axis(s.x, s.w, b.x0, b.x1);
    let (y, h) = axis(s.y, s.h, b.y0, b.y1);
    (x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: (u32, u32) = (400, 300);

    fn sel(x: f32, y: f32, w: f32, h: f32) -> Sel {
        Sel { x, y, w, h }
    }

    #[test]
    fn full_covers_the_image() {
        assert_eq!(full(IMAGE), sel(0.0, 0.0, 400.0, 300.0));
    }

    #[test]
    fn edge_stops_at_the_image_border() {
        assert_eq!(drag(full(IMAGE), Handle::E, 50.0, 0.0, None, IMAGE, Bounds::image(IMAGE), 0.0).w, 400.0);
    }

    #[test]
    fn edge_past_its_opposite_stops_one_pixel_before() {
        let s = drag(full(IMAGE), Handle::W, 500.0, 0.0, None, IMAGE, Bounds::image(IMAGE), 0.0);
        assert_eq!((s.x, s.w), (399.0, 1.0));
    }

    #[test]
    fn move_is_clamped_without_resizing() {
        assert_eq!(drag(full(IMAGE), Handle::Move, -10.0, -10.0, None, IMAGE, Bounds::image(IMAGE), 0.0), full(IMAGE));
        assert_eq!(drag(sel(10.0, 10.0, 100.0, 50.0), Handle::Move, 1000.0, -5.0, None, IMAGE, Bounds::image(IMAGE), 0.0), sel(300.0, 5.0, 100.0, 50.0));
    }

    #[test]
    fn corner_with_ratio_keeps_the_opposite_corner() {
        assert_eq!(drag(sel(0.0, 0.0, 300.0, 300.0), Handle::SE, -100.0, 0.0, Some(1.0), IMAGE, Bounds::image(IMAGE), 0.0), sel(0.0, 0.0, 200.0, 200.0));
        assert_eq!(drag(sel(100.0, 0.0, 300.0, 300.0), Handle::NW, 50.0, 0.0, Some(1.0), IMAGE, Bounds::image(IMAGE), 0.0), sel(150.0, 50.0, 250.0, 250.0));
    }

    #[test]
    fn edge_with_ratio_centers_the_other_axis() {
        let s = drag(sel(0.0, 50.0, 200.0, 200.0), Handle::E, -100.0, 0.0, Some(1.0), IMAGE, Bounds::image(IMAGE), 0.0);
        assert_eq!(s, sel(0.0, 100.0, 100.0, 100.0));
        // Growing past the image height shrinks to fit.
        let s = drag(sel(0.0, 50.0, 200.0, 200.0), Handle::E, 300.0, 0.0, Some(1.0), IMAGE, Bounds::image(IMAGE), 0.0);
        assert_eq!(s, sel(0.0, 0.0, 300.0, 300.0));
    }

    #[test]
    fn apply_ratio_is_the_largest_centered_fit() {
        assert_eq!(apply_ratio(full(IMAGE), Some(1.0), IMAGE), sel(50.0, 0.0, 300.0, 300.0));
        assert_eq!(apply_ratio(full(IMAGE), Some(16.0 / 9.0), IMAGE), sel(0.0, 37.5, 400.0, 225.0));
        assert_eq!(apply_ratio(sel(10.0, 10.0, 20.0, 20.0), None, IMAGE), sel(10.0, 10.0, 20.0, 20.0));
        // Centered on the selection, shifted back inside the image.
        assert_eq!(apply_ratio(sel(0.0, 0.0, 10.0, 10.0), Some(1.0), IMAGE), sel(0.0, 0.0, 300.0, 300.0));
    }

    #[test]
    fn to_pixels_is_rounded_and_never_empty() {
        assert_eq!(to_pixels(sel(0.4, 0.4, 0.2, 0.2), Bounds::image(IMAGE)), (0, 0, 1, 1));
        assert_eq!(to_pixels(sel(10.4, 20.6, 99.8, 50.0), Bounds::image(IMAGE)), (10, 21, 100, 50));
        assert_eq!(to_pixels(sel(399.9, 299.9, 5.0, 5.0), Bounds::image(IMAGE)), (395, 295, 5, 5));
    }

    #[test]
    fn to_pixels_keeps_equal_lengths_equal() {
        let (_, _, w, h) = to_pixels(sel(0.0, 99.7, 100.6, 100.6), Bounds::image(IMAGE));
        assert_eq!((w, h), (101, 101));
    }

    #[test]
    fn ratio_entries_follow_cropper_aspect_ratios() {
        let labels: Vec<&str> = RATIOS.iter().map(|r| r.0).collect();
        assert_eq!(labels, ["TRANSFORM_CROP_FREE", "TRANSFORM_CROP_SAME", "1:1", "16:9", "16:10", "4:3"]);
        assert_eq!(ratio(0, IMAGE), None);
        assert_eq!(ratio(1, IMAGE), Some(400.0 / 300.0));
        assert_eq!(ratio(3, IMAGE), Some(16.0 / 9.0));
        assert_eq!(ratio(99, IMAGE), None);
    }

    #[test]
    fn non_finite_deltas_change_nothing() {
        let square = apply_ratio(full(IMAGE), Some(1.0), IMAGE);
        assert_eq!(drag(square, Handle::SE, f32::NAN, f32::INFINITY, Some(1.0), IMAGE, Bounds::image(IMAGE), 0.0), square);
        assert_eq!(drag(full(IMAGE), Handle::Move, f32::NAN, 0.0, None, IMAGE, Bounds::image(IMAGE), 0.0), full(IMAGE));
    }

    const HANDLES: [Handle; 9] = [Handle::N, Handle::S, Handle::E, Handle::W, Handle::NE, Handle::NW, Handle::SE, Handle::SW, Handle::Move];

    fn assert_inside(s: Sel, b: Bounds, context: &str) {
        assert!(b.contains(s), "{s:?} {b:?} {context}");
    }

    /// 30% of the image size of room on each side, as the cropper leaves around the picture.
    fn padded(image: (u32, u32)) -> Bounds {
        let (w, h) = (image.0 as f32 * 0.3, image.1 as f32 * 0.3);
        Bounds {
            x0: -w,
            y0: -h,
            x1: image.0 as f32 + w,
            y1: image.1 as f32 + h,
        }
    }

    /// The bounds and snap distances every property runs against: the image alone (as before), padded, padded with snapping.
    fn variants(image: (u32, u32)) -> [(Bounds, f32); 3] {
        [(Bounds::image(image), 0.0), (padded(image), 0.0), (padded(image), 8.0)]
    }

    /// A fixed ratio holds up to rounding: one side is off by under 1px of length (on tiny images the sides cannot both be whole and exact).
    fn assert_ratio(s: Sel, r: Option<f32>, context: &str) {
        let Some(r) = r else { return };
        let off = (s.w - s.h * r).abs().min((s.h - s.w / r).abs());
        assert!(off < 1.0 + 1e-3, "ratio {r}: {s:?} off by {off} ({context})");
    }

    /// Reviewer case: with the image's own ratio, h capped at iw / r gave w = h * r one ulp above iw, and `clamp` panicked.
    #[test]
    fn same_ratio_edge_drags_on_1013x600_do_not_panic() {
        let image = (1013, 600);
        let r = ratio(1, image);
        let start = apply_ratio(full(image), r, image);
        let small = apply_ratio(Sel { x: 400.0, y: 250.0, w: 100.0, h: 100.0 }, None, image);
        for (b, snap) in variants(image) {
            for handle in HANDLES {
                for (dx, dy) in [(-1000.0, -1000.0), (1000.0, 1000.0), (-1000.0, 1000.0), (1000.0, -1000.0), (0.0, -1000.0), (0.0, 1000.0), (-1000.0, 0.0), (1000.0, 0.0)] {
                    for from in [start, drag(small, Handle::SE, 0.0, 0.0, r, image, b, snap)] {
                        assert_inside(drag(from, handle, dx, dy, r, image, b, snap), b, &format!("{handle:?} {dx} {dy}"));
                    }
                }
            }
        }
    }

    #[test]
    fn every_size_ratio_and_handle_stays_inside() {
        let awkward = [(3, 21), (1013, 600), (1013, 1200), (1015, 600), (4284, 5712), (7680, 5200)];
        let sizes = (1..=64u32).flat_map(|w| (1..=64u32).map(move |h| (w, h))).chain(awkward);
        let deltas = [(-1e5, -1e5), (1e5, 1e5), (-1e5, 1e5), (1e5, -1e5), (0.0, -1e5), (0.0, 1e5), (-1e5, 0.0), (1e5, 0.0)];
        for image in sizes {
            for r in [ratio(1, image), Some(1.0), Some(16.0 / 9.0), Some(9.0 / 16.0), Some(0.1), Some(10.0)] {
                let large = apply_ratio(full(image), r, image);
                assert_inside(large, Bounds::image(image), "apply_ratio");
                assert_ratio(large, r, "apply_ratio");
                for (b, snap) in variants(image) {
                    let small = drag(large, Handle::SE, -1e5, -1e5, r, image, b, snap);
                    assert_inside(small, b, "shrunk");
                    assert_ratio(small, r, "shrunk");
                    for handle in HANDLES {
                        for (dx, dy) in deltas {
                            for from in [large, small] {
                                let moved = drag(from, handle, dx, dy, r, image, b, snap);
                                assert_inside(moved, b, &format!("{handle:?} {dx} {dy} {r:?} {snap}"));
                                if handle != Handle::Move {
                                    assert_ratio(moved, r, &format!("{handle:?} {dx} {dy} {image:?} {snap}"));
                                }
                                let (x, y, w, h) = to_pixels(moved, b);
                                assert!(w >= 1 && h >= 1 && x as f32 >= b.x0 - 0.5 && y as f32 >= b.y0 - 0.5, "{moved:?} {b:?}");
                                assert!((x + w as i32) as f32 <= b.x1 + 0.5 && (y + h as i32) as f32 <= b.y1 + 0.5, "{moved:?} {b:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn random_drags_stay_valid() {
        let mut seed: u32 = 12345;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        // Index 0 is free, 1 the image's own ratio (as `RATIOS`), the rest fixed.
        let fixed = [1.0, 16.0 / 9.0, 4.0 / 3.0, 0.25];
        for round in 0..30 {
            let image = (16 + next() % 2000, 16 + next() % 2000);
            let (b, snap) = variants(image)[round % 3];
            let mut choice = 0;
            let mut s = full(image);
            for _ in 0..200 {
                // The ratio changes now and then; the selection is only re-fitted to it then, as the combo does.
                if next() % 8 == 0 {
                    choice = next() as usize % (fixed.len() + 2);
                    let r = if choice < 2 { ratio(choice, image) } else { Some(fixed[choice - 2]) };
                    s = apply_ratio(s, r, image);
                }
                let r = if choice < 2 { ratio(choice, image) } else { Some(fixed[choice - 2]) };
                let handle = HANDLES[next() as usize % HANDLES.len()];
                let dx = (next() % 4000) as f32 - 2000.0 + 0.37;
                let dy = (next() % 4000) as f32 - 2000.0 - 0.61;
                s = drag(s, handle, dx, dy, r, image, b, snap);
                assert_inside(s, b, &format!("{handle:?} {image:?} {snap}"));
                if let Some(r) = r {
                    assert!((s.w - s.h * r).abs() <= 1.0, "{s:?} {r} {handle:?} {image:?}");
                }
            }
        }
    }

    const PAD: Bounds = Bounds { x0: -100.0, y0: -50.0, x1: 500.0, y1: 350.0 };

    #[test]
    fn edge_goes_past_the_image_up_to_the_bounds() {
        assert_eq!(drag(full(IMAGE), Handle::E, 50.0, 0.0, None, IMAGE, PAD, 0.0), sel(0.0, 0.0, 450.0, 300.0));
        assert_eq!(drag(full(IMAGE), Handle::NW, -1e5, -1e5, None, IMAGE, PAD, 0.0), sel(-100.0, -50.0, 500.0, 350.0));
    }

    #[test]
    fn move_goes_past_the_image() {
        assert_eq!(drag(sel(10.0, 10.0, 100.0, 50.0), Handle::Move, -60.0, 1000.0, None, IMAGE, PAD, 0.0), sel(-50.0, 300.0, 100.0, 50.0));
    }

    #[test]
    fn edge_snaps_to_image_edge_within_distance() {
        assert_eq!(drag(full(IMAGE), Handle::E, 5.0, 0.0, None, IMAGE, PAD, 8.0).w, 400.0);
        assert_eq!(drag(full(IMAGE), Handle::E, 9.0, 0.0, None, IMAGE, PAD, 8.0).w, 409.0);
        // From inside the image too, and onto the far image edge.
        assert_eq!(drag(sel(10.0, 10.0, 100.0, 100.0), Handle::W, -4.0, 0.0, None, IMAGE, PAD, 8.0), sel(0.0, 10.0, 110.0, 100.0));
        assert_eq!(drag(sel(-80.0, 10.0, 70.0, 100.0), Handle::E, 13.0, 0.0, None, IMAGE, PAD, 8.0), sel(-80.0, 10.0, 80.0, 100.0));
    }

    #[test]
    fn move_snaps_left_edge() {
        assert_eq!(drag(sel(10.0, 10.0, 100.0, 50.0), Handle::Move, -16.0, 0.0, None, IMAGE, PAD, 8.0), sel(0.0, 10.0, 100.0, 50.0));
        // The right edge snaps as well, size kept.
        assert_eq!(drag(sel(10.0, 10.0, 100.0, 50.0), Handle::Move, 295.0, 0.0, None, IMAGE, PAD, 8.0), sel(300.0, 10.0, 100.0, 50.0));
    }

    #[test]
    fn snap_zero_disables() {
        assert_eq!(drag(full(IMAGE), Handle::E, 5.0, 0.0, None, IMAGE, PAD, 0.0).w, 405.0);
        assert_eq!(drag(sel(10.0, 10.0, 100.0, 50.0), Handle::Move, -16.0, 0.0, None, IMAGE, PAD, 0.0).x, -6.0);
    }

    #[test]
    fn ratio_snap_keeps_the_ratio() {
        // E edge with 1:1 released 5px before the image edge: the width snaps to 400, the height follows centered.
        assert_eq!(drag(sel(0.0, 0.0, 300.0, 300.0), Handle::E, 95.0, 0.0, Some(1.0), IMAGE, PAD, 8.0), sel(0.0, -50.0, 400.0, 400.0));
        // Corner: the nearest moving edge drives, the opposite corner stays.
        assert_eq!(drag(sel(0.0, 0.0, 200.0, 200.0), Handle::SE, 95.0, 95.0, Some(1.0), IMAGE, PAD, 8.0), sel(0.0, 0.0, 300.0, 300.0));
        // A snap that would leave the bounds is dropped: 300 wide at 1:3 is 900 high, past the 400 of the bounds.
        let tall = Some(1.0 / 3.0);
        let s = drag(sel(260.0, 0.0, 30.0, 90.0), Handle::E, 105.0, 0.0, tall, IMAGE, PAD, 8.0);
        assert!(s.x + s.w < 395.0, "{s:?}");
        assert!((s.w / s.h - 1.0 / 3.0).abs() < 1e-5);
    }

    #[test]
    fn to_pixels_can_be_negative() {
        assert_eq!(to_pixels(sel(-20.4, -10.6, 440.8, 320.0), PAD), (-20, -11, 441, 320));
        assert_eq!(to_pixels(sel(-1e5, -1e5, 1.0, 1.0), PAD), (-100, -50, 1, 1));
    }
}
