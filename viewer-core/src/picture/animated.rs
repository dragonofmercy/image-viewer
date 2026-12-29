use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, DynamicImage, Frames, ImageDecoder, ImageResult};

use super::{Frame, LoadError, Picture};

/// Frames shorter than this (or zero) are shown for `DEFAULT_DELAY_MS`, as browsers do.
const MIN_DELAY_MS: u32 = 20;
const DEFAULT_DELAY_MS: u32 = 100;

pub(super) enum Sniffed {
    Animated(Picture),
    /// Any other file, or a still WebP or PNG: the caller decodes it normally. `partial`: it has an animation that cannot be played.
    Still {
        partial: bool,
    },
}

/// Decodes every composited frame of a GIF, animated WebP or animated PNG, sniffed from the file content.
pub(super) fn load_animated(path: &Path) -> Result<Sniffed, LoadError> {
    let still = Ok(Sniffed::Still { partial: false });
    let mut input = BufReader::new(File::open(path)?);
    let mut magic = [0u8; 12];
    let n = input.read(&mut magic)?;
    input.rewind()?;
    let magic = &magic[..n];
    if magic.starts_with(b"GIF8") {
        collect(GifDecoder::new(input)?, |d| Ok(d.into_frames())).map(Sniffed::Animated)
    } else if magic.len() == 12 && &magic[..4] == b"RIFF" && &magic[8..] == b"WEBP" {
        let decoder = WebPDecoder::new(input)?;
        if decoder.has_animation() { collect(decoder, |d| Ok(d.into_frames())).map(Sniffed::Animated) } else { still }
    } else if magic.starts_with(b"\x89PNG\r\n\x1a\n") {
        let decoder = PngDecoder::with_limits(input, super::decode_limits())?;
        if !decoder.is_apng()? {
            return still;
        }
        // An animation the decoder refuses (16-bit) is shown as its still image.
        Ok(collect(decoder, |d| Ok(d.apng()?.into_frames())).map_or(Sniffed::Still { partial: true }, Sniffed::Animated))
    } else {
        still
    }
}

fn collect<'a, D: ImageDecoder>(mut decoder: D, into_frames: impl FnOnce(D) -> ImageResult<Frames<'a>>) -> Result<Picture, LoadError> {
    decoder.set_limits(super::decode_limits())?;
    let (exif, icc) = super::metadata::read(&mut decoder);
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let bits = decoder.color_type().bits_per_pixel();
    // The decoder composites onto a canvas-sized buffer (the WebP one ignores the limits), then every frame is a canvas-sized copy.
    let (w, h) = decoder.dimensions();
    let frame_bytes = super::rgba_bytes(w, h);
    // Canvas + first frame before any decoding: also rejects a canvas of exactly 4 GiB, whose size image-webp computes in u32 (overflow panic).
    let mut used = 0;
    super::reserve(&mut used, frame_bytes.saturating_mul(2))?;
    let mut frames = Vec::new();
    for frame in into_frames(decoder)? {
        // A stream cut mid-frame still shows the frames decoded before the cut; only an empty result is an error.
        let frame = match frame {
            Ok(f) => f,
            Err(e) if frames.is_empty() => return Err(e.into()),
            Err(_) => break,
        };
        if !frames.is_empty() {
            super::reserve(&mut used, frame_bytes)?;
        }
        let (num, den) = frame.delay().numer_denom_ms();
        let ms = (f64::from(num) / f64::from(den.max(1))).round() as u32;
        let mut img = DynamicImage::ImageRgba8(frame.into_buffer());
        img.apply_orientation(orientation);
        frames.push(Frame {
            pixels: img.into_rgba8(),
            delay_ms: if ms < MIN_DELAY_MS { DEFAULT_DELAY_MS } else { ms },
        });
    }
    if frames.is_empty() {
        return Err(LoadError::Decode("no frames".to_string()));
    }
    Ok(Picture {
        frames,
        icon_frames: Vec::new(),
        icon_index: 0,
        bits_per_pixel: bits,
        modified: false,
        exif,
        profile: icc.map(super::color::Profile::new),
        partial: false,
        vector: None,
        display: None,
    })
}
