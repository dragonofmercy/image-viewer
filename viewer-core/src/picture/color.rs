//! Conversion of pixels tagged with an embedded RGB profile to sRGB, what the screen, the clipboard and formats without a profile expect.

use std::sync::Arc;

use image::RgbaImage;
use moxcms::{ColorProfile, Layout, Transform8BitExecutor, TransformOptions};

/// The embedded profile, with its conversion when its colors differ from sRGB.
pub(super) struct Profile {
    pub(super) icc: Vec<u8>,
    pub(super) to_srgb: Option<ToSrgb>,
}

impl Profile {
    pub(super) fn new(icc: Vec<u8>) -> Profile {
        Profile { to_srgb: ToSrgb::new(&icc), icc }
    }
}

pub struct ToSrgb(Arc<Transform8BitExecutor>);

/// Channel difference under which a profile counts as sRGB: most photos carry one, and converting them would only cost time.
const SAME: u8 = 2;

impl ToSrgb {
    /// None when the profile is unusable (the pixels are then shown as they are) or is sRGB itself.
    fn new(icc: &[u8]) -> Option<ToSrgb> {
        let profile = ColorProfile::new_from_slice(icc).ok()?;
        let transform = profile.create_transform_8bit(Layout::Rgba, &ColorProfile::new_srgb(), Layout::Rgba, TransformOptions::default()).ok()?;
        let steps = || (0..=255u8).step_by(51);
        let probe: Vec<u8> = steps().flat_map(|r| steps().flat_map(move |g| steps().flat_map(move |b| [r, g, b, 255]))).collect();
        let mut out = vec![0; probe.len()];
        transform.transform(&probe, &mut out).ok()?;
        probe.iter().zip(&out).any(|(a, b)| a.abs_diff(*b) > SAME).then_some(ToSrgb(transform))
    }

    pub(super) fn convert(&self, pixels: &RgbaImage) -> RgbaImage {
        let mut out = RgbaImage::new(pixels.width(), pixels.height());
        self.convert_into(pixels, &mut out);
        out
    }

    /// Writes the converted RGBA bytes to `out`, of the same length. Runs on every core: this is called on the UI thread each time a picture is shown.
    pub fn convert_into(&self, pixels: &RgbaImage, out: &mut [u8]) {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let chunk = pixels.as_raw().len().div_ceil(4 * threads).max(64 * 1024) * 4;
        std::thread::scope(|s| {
            for (from, to) in pixels.as_raw().chunks(chunk).zip(out.chunks_mut(chunk)) {
                s.spawn(move || {
                    // Fails only on mismatched lengths, which are equal here.
                    if self.0.transform(from, to).is_err() {
                        to.copy_from_slice(from);
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_different_usable_profile_converts() {
        assert!(ToSrgb::new(&ColorProfile::new_display_p3().encode().unwrap()).is_some());
        assert!(ToSrgb::new(&ColorProfile::new_adobe_rgb().encode().unwrap()).is_some());
        assert!(ToSrgb::new(&ColorProfile::new_srgb().encode().unwrap()).is_none());
        assert!(ToSrgb::new(b"not a profile").is_none());
    }

    #[test]
    fn every_chunk_is_converted_and_alpha_kept() {
        let to_srgb = ToSrgb::new(&ColorProfile::new_display_p3().encode().unwrap()).unwrap();
        let out = to_srgb.convert(&RgbaImage::from_pixel(1001, 701, image::Rgba([200, 100, 100, 77])));
        let first = out.get_pixel(0, 0).0;
        assert!(first[0] > 205 && first[1] < 100 && first[3] == 77, "{first:?}");
        assert!(out.pixels().all(|p| p.0 == first));
    }
}
