use std::fmt;
use std::io::{BufWriter, Seek, Write};
use std::path::Path;

use image::codecs::gif::{GifEncoder, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::tiff::TiffEncoder;
use image::imageops;
use image::{Delay, ImageEncoder, ImageFormat, RgbaImage};

use super::{Frame, Picture, encode_jxl, metadata};
use crate::files::{SAVE_FILE_TYPES, normalize_extension};

/// EXIF must fit one APP1 segment (65533 data bytes, minus the "Exif\0\0" prefix); the encoder writes the length unchecked.
const JPEG_MAX_EXIF: usize = 65533 - 6;
/// ICC spans at most 255 APP2 segments of 65533 - 14 bytes; above that the encoder fails the whole save.
const JPEG_MAX_ICC: usize = 255 * (65533 - 14);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotate {
    None,
    Rotate90,
    Rotate180,
    Rotate270,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flip {
    None,
    Horizontal,
    Vertical,
}

#[derive(Debug)]
pub enum SaveError {
    UnsupportedFormat(String),
    Encode(String),
    Io(std::io::Error),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::UnsupportedFormat(e) => write!(f, "unsupported save format: {e}"),
            SaveError::Encode(e) => write!(f, "encode error: {e}"),
            SaveError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for SaveError {}

impl From<std::io::Error> for SaveError {
    fn from(e: std::io::Error) -> Self {
        SaveError::Io(e)
    }
}

impl From<image::ImageError> for SaveError {
    fn from(e: image::ImageError) -> Self {
        SaveError::Encode(e.to_string())
    }
}

impl Picture {
    /// Frames the transforms act on: every frame, or only the selected icon size.
    fn frames_mut(&mut self) -> &mut [Frame] {
        match self.icon_frames.get_mut(self.icon_index) {
            Some(f) => std::slice::from_mut(f),
            None => &mut self.frames,
        }
    }

    /// Rotates clockwise first, then flips.
    pub fn rotate_flip(&mut self, rotate: Rotate, flip: Flip) {
        for f in self.frames_mut() {
            let img = &mut f.pixels;
            match rotate {
                Rotate::None => {}
                Rotate::Rotate90 => *img = imageops::rotate90(img),
                Rotate::Rotate180 => imageops::rotate180_in_place(img),
                Rotate::Rotate270 => *img = imageops::rotate270(img),
            }
            match flip {
                Flip::None => {}
                Flip::Horizontal => imageops::flip_horizontal_in_place(img),
                Flip::Vertical => imageops::flip_vertical_in_place(img),
            }
        }
        self.vector = None;
        if let Some((dw, dh)) = self.display
            && matches!(rotate, Rotate::Rotate90 | Rotate::Rotate270)
        {
            self.display = Some((dh, dw));
        }
        self.modified = true;
    }

    /// The rectangle may extend past the image: the area outside it is transparent. An empty rectangle does nothing.
    pub fn crop(&mut self, x: i32, y: i32, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        let (iw, ih) = self.current().dimensions();
        for f in self.frames_mut() {
            let mut canvas = RgbaImage::new(w, h);
            imageops::replace(&mut canvas, &f.pixels, -i64::from(x), -i64::from(y));
            f.pixels = canvas;
        }
        self.vector = None;
        if let Some((dw, dh)) = self.display {
            let scaled = |n: u32, d: u32, r: u32| ((u64::from(n) * u64::from(d) + u64::from(r) / 2) / u64::from(r)).max(1) as u32;
            self.display = Some((scaled(w, dw, iw), scaled(h, dh, ih)));
        }
        self.modified = true;
    }

    /// Encodes into a temp file next to `path`, then replaces `path`: a failure leaves the original untouched.
    pub fn save(&mut self, path: &Path, ext: &str, quality: Option<u8>) -> Result<(), SaveError> {
        let ext = normalize_extension(ext);
        if !SAVE_FILE_TYPES.contains(&ext.as_str()) {
            return Err(SaveError::UnsupportedFormat(ext));
        }
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut temp = tempfile::Builder::new().prefix(".save-").tempfile_in(dir)?;
        let mut out = BufWriter::new(temp.as_file_mut());
        self.encode(&ext, quality.unwrap_or(100).clamp(1, 100), &mut out)?;
        // Explicit flush: BufWriter's Drop would swallow a write error and persist a truncated file.
        out.into_inner().map_err(|e| SaveError::Io(e.into_error()))?;
        // Flush to disk before the replace: a power cut must not leave a journaled rename over unwritten data.
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| SaveError::Io(e.error))?;
        self.modified = false;
        self.partial = false;
        Ok(())
    }

    fn encode(&self, ext: &str, quality: u8, out: &mut (impl Write + Seek)) -> Result<(), SaveError> {
        // These formats are written without the profile: the pixels must be sRGB by themselves.
        let converted: Vec<Frame> = match &self.to_srgb {
            Some(t) if matches!(ext, ".bmp" | ".tga" | ".gif" | ".jxl") => self
                .frames()
                .iter()
                .map(|f| Frame {
                    pixels: t.convert(&f.pixels),
                    delay_ms: f.delay_ms,
                })
                .collect(),
            _ => Vec::new(),
        };
        let frames = if converted.is_empty() { self.frames() } else { &converted };
        let pixels: &RgbaImage = &frames[0].pixels;
        let (w, h) = pixels.dimensions();
        match ext {
            ".jxl" => out.write_all(&encode_jxl(pixels).map_err(SaveError::Encode)?)?,
            ".jpg" => on_white(pixels).write_with_encoder(self.with_metadata(JpegEncoder::new_with_quality(&mut *out, quality), JPEG_MAX_EXIF, JPEG_MAX_ICC))?,
            ".png" if frames.len() > 1 => self.encode_animated_png(frames, out).map_err(|e| SaveError::Encode(format!("animated PNG: {e}")))?,
            ".png" => pixels.write_with_encoder(self.with_metadata(PngEncoder::new(&mut *out), usize::MAX, usize::MAX))?,
            ".bmp" => pixels.write_to(&mut *out, ImageFormat::Bmp)?,
            ".tga" => pixels.write_to(&mut *out, ImageFormat::Tga)?,
            // The image crate's TIFF encoder takes the ICC profile but has no EXIF support.
            ".tiff" => pixels.write_with_encoder(self.with_metadata(TiffEncoder::new(&mut *out), usize::MAX, usize::MAX))?,
            ".gif" => {
                // The default quantizer speed (1) is the slowest; the gif crate documents 10 as a good speed/quality compromise.
                let mut enc = GifEncoder::new_with_speed(&mut *out, 10);
                enc.set_repeat(Repeat::Infinite)?;
                enc.encode_frames(frames.iter().map(|f| image::Frame::from_parts(f.pixels.clone(), 0, 0, Delay::from_numer_denom_ms(f.delay_ms, 1))))?;
                drop(enc);
            }
            ".webp" => {
                let bare = if frames.len() > 1 {
                    encode_animated_webp(frames, quality)?
                } else {
                    webp::Encoder::from_rgba(pixels.as_raw(), w, h).encode_simple(false, f32::from(quality)).map_err(|e| SaveError::Encode(format!("{e:?}")))?.to_vec()
                };
                out.write_all(&metadata::add_webp_chunks(bare, w, h, self.icc.as_deref(), self.exif.as_deref()))?;
            }
            _ => return Err(SaveError::UnsupportedFormat(ext.to_string())),
        }
        Ok(())
    }

    /// Animated PNG looping forever. Each frame after the first holds only the rectangle that changed, drawn over the frame before.
    fn encode_animated_png(&self, frames: &[Frame], out: &mut impl Write) -> Result<(), png::EncodingError> {
        let (w, h) = frames[0].pixels.dimensions();
        let mut info = png::Info::with_size(w, h);
        info.color_type = png::ColorType::Rgba;
        info.bit_depth = png::BitDepth::Eight;
        info.icc_profile = self.icc.as_deref().map(Into::into);
        info.exif_metadata = self.exif.as_deref().map(Into::into);
        let mut encoder = png::Encoder::with_info(out, info)?;
        encoder.set_animated(u32::try_from(frames.len()).unwrap_or(u32::MAX), 0)?;
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder.write_header()?;
        let mut previous: Option<&RgbaImage> = None;
        for f in frames {
            let (x, y, fw, fh) = previous.map_or((0, 0, w, h), |p| changed_rect(p, &f.pixels));
            // Back to the corner first: the new size is checked against the position of the frame before.
            writer.set_frame_position(0, 0)?;
            writer.set_frame_dimension(fw, fh)?;
            writer.set_frame_position(x, y)?;
            // Milliseconds, or whole seconds when they do not fit.
            let (num, den) = u16::try_from(f.delay_ms).map_or_else(|_| (u16::try_from(f.delay_ms / 1000).unwrap_or(u16::MAX), 1), |ms| (ms, 1000));
            writer.set_frame_delay(num, den)?;
            writer.write_image_data(imageops::crop_imm(&f.pixels, x, y, fw, fh).to_image().as_raw())?;
            previous = Some(&f.pixels);
        }
        writer.finish()
    }

    /// Hands the picture's metadata to an encoder. A blob over the format's limit is left out rather than failing the save or writing a corrupt file.
    fn with_metadata<E: ImageEncoder>(&self, mut encoder: E, max_exif: usize, max_icc: usize) -> E {
        // Unsupported (TIFF EXIF) is the only error these setters return: the save goes on without it.
        if let Some(icc) = self.icc.as_ref().filter(|b| b.len() <= max_icc) {
            let _ = encoder.set_icc_profile(icc.clone());
        }
        if let Some(exif) = self.exif.as_ref().filter(|b| b.len() <= max_exif) {
            let _ = encoder.set_exif_metadata(exif.clone());
        }
        encoder
    }
}

/// Smallest rectangle (x, y, w, h) holding every pixel that differs between two images of the same size; one pixel when none does, as a
/// PNG frame cannot be empty.
fn changed_rect(a: &RgbaImage, b: &RgbaImage) -> (u32, u32, u32, u32) {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in b.enumerate_pixels() {
        if a.get_pixel(x, y) != p {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    if x0 > x1 { (0, 0, 1, 1) } else { (x0, y0, x1 - x0 + 1, y1 - y0 + 1) }
}

/// Lossy animated WebP, looping forever, with the still encoder's quality mapping.
/// JPEG has no alpha: composite over white. Dropping it (as 1.x did) shows whatever colour hides under transparent pixels.
fn on_white(pixels: &RgbaImage) -> image::RgbImage {
    image::RgbImage::from_fn(pixels.width(), pixels.height(), |x, y| {
        let [r, g, b, a] = pixels.get_pixel(x, y).0;
        let over = |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

fn encode_animated_webp(frames: &[Frame], quality: u8) -> Result<Vec<u8>, SaveError> {
    let err = |e: String| SaveError::Encode(format!("animated WebP: {e}"));
    let (w, h) = frames[0].pixels.dimensions();
    // libwebp reads every frame as a canvas-sized buffer.
    if frames.iter().any(|f| f.pixels.dimensions() != (w, h)) {
        return Err(err("frames differ in size".into()));
    }
    let mut config = webp::WebPConfig::new().map_err(|_| err("config".into()))?;
    config.lossless = 0;
    config.alpha_compression = 1;
    config.quality = f32::from(quality);
    let mut encoder = webp::AnimEncoder::new(w, h, &config);
    let mut timestamp = 0i32;
    for f in frames {
        encoder.add_frame(webp::AnimFrame::from_rgba(f.pixels.as_raw(), w, h, timestamp));
        timestamp = i32::try_from(f.delay_ms).ok().and_then(|d| timestamp.checked_add(d)).ok_or_else(|| err("animation too long".into()))?;
    }
    let mut out = encoder.try_encode().map_err(|e| err(format!("{e:?}")))?.to_vec();
    metadata::set_webp_animation_length(&mut out, timestamp as u32);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageDecoder;
    use std::io::Cursor;

    #[test]
    fn jpeg_composites_transparency_on_white() {
        let pixels = RgbaImage::from_fn(3, 1, |x, _| image::Rgba([[0, 128, 0, 0], [0, 0, 0, 128], [10, 20, 30, 255]][x as usize]));
        assert_eq!(on_white(&pixels).into_raw(), [255, 255, 255, 127, 127, 127, 10, 20, 30]);
    }

    #[test]
    fn changed_rect_bounds_the_differences() {
        let a = RgbaImage::new(8, 6);
        let mut b = a.clone();
        assert_eq!(changed_rect(&a, &b), (0, 0, 1, 1));
        b.put_pixel(2, 4, image::Rgba([0, 0, 0, 1]));
        assert_eq!(changed_rect(&a, &b), (2, 4, 1, 1));
        b.put_pixel(7, 1, image::Rgba([9, 0, 0, 0]));
        assert_eq!(changed_rect(&a, &b), (2, 1, 6, 4));
    }

    #[test]
    fn animated_png_round_trips_partial_and_transparent_frames() {
        let blank = RgbaImage::from_pixel(64, 48, image::Rgba([10, 20, 30, 255]));
        let with = |x, y, p| {
            let mut img = blank.clone();
            img.put_pixel(x, y, image::Rgba(p));
            img
        };
        // A pixel that turns transparent, one in the far corner after it, a frame equal to the one before, a delay over 65 s.
        let images = [blank.clone(), with(5, 6, [0, 0, 0, 0]), with(63, 47, [1, 2, 3, 128]), with(63, 47, [1, 2, 3, 128]), blank.clone()];
        let delays = [40, 70, 33, 1000, 70_000];
        let mut pic = Picture::from_rgba(blank.clone(), 32);
        pic.icc = Some([&[0; 16][..], b"RGB ", &[0; 20]].concat());
        pic.frames = images.iter().zip(delays).map(|(i, delay_ms)| Frame { pixels: i.clone(), delay_ms }).collect();
        pic.modified = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        pic.save(&path, ".png", None).unwrap();
        let back = crate::picture::load_path(&path).unwrap();
        assert!(!back.partial());
        assert_eq!(back.icc, pic.icc);
        assert_eq!(back.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>(), delays);
        assert!(back.frames.iter().zip(&images).all(|(f, i)| f.pixels == *i));
    }

    #[test]
    fn animated_gif_keeps_every_frame_and_delay() {
        let mut pic = Picture::from_rgba(RgbaImage::new(8, 8), 32);
        pic.frames[0].delay_ms = 40;
        pic.frames.push(Frame {
            pixels: RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255])),
            delay_ms: 70,
        });
        let mut bytes = Cursor::new(Vec::new());
        pic.encode(".gif", 100, &mut bytes).unwrap();
        let bytes = bytes.into_inner();
        let dec = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).unwrap();
        let frames = image::AnimationDecoder::into_frames(dec).collect_frames().unwrap();
        let delays: Vec<_> = frames.iter().map(|f| f.delay().numer_denom_ms()).map(|(n, d)| n / d).collect();
        assert_eq!(delays, [40, 70]);
    }

    #[test]
    fn animated_webp_keeps_frames_delays_and_metadata() {
        let mut pic = Picture::from_rgba(RgbaImage::from_pixel(8, 6, image::Rgba([200, 30, 30, 255])), 32);
        pic.frames[0].delay_ms = 40;
        for (delay_ms, rgba) in [(70, [30, 200, 30, 255]), (500, [30, 30, 200, 128])] {
            pic.frames.push(Frame {
                pixels: RgbaImage::from_pixel(8, 6, image::Rgba(rgba)),
                delay_ms,
            });
        }
        pic.icc = Some(b"icc!".to_vec());
        pic.exif = Some(b"II*\0exif".to_vec());
        let mut bytes = Cursor::new(Vec::new());
        pic.encode(".webp", 90, &mut bytes).unwrap();
        let bytes = bytes.into_inner();
        let fourccs: Vec<&[u8]> = metadata::webp_chunks(&bytes).unwrap().iter().map(|c| c.0).collect();
        assert_eq!(fourccs, [&b"VP8X"[..], b"ICCP", b"ANIM", b"ANMF", b"ANMF", b"ANMF", b"EXIF"]);
        let mut dec = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).unwrap();
        assert!(dec.has_animation());
        assert_eq!(dec.icc_profile().unwrap().as_deref(), Some(&b"icc!"[..]));
        assert_eq!(dec.exif_metadata().unwrap().as_deref(), Some(&b"II*\0exif"[..]));
        let frames = image::AnimationDecoder::into_frames(dec).collect_frames().unwrap();
        let delays: Vec<_> = frames.iter().map(|f| f.delay().numer_denom_ms()).map(|(n, d)| n / d).collect();
        assert_eq!(delays, [40, 70, 500]);
        let alpha = frames[2].buffer().get_pixel(4, 3)[3];
        assert!(alpha.abs_diff(128) <= 4, "alpha {alpha}");
    }
}
