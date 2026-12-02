mod support;

use support::*;
use viewer_core::files::SAVE_FILE_TYPES;
use viewer_core::picture::{self, Flip, Picture, Rotate, SaveError};

fn load(dir: &tempfile::TempDir, name: &str, w: u32, h: u32) -> Picture {
    picture::load_path(&save_sample(dir, name, w, h)).unwrap()
}

#[test]
fn rotate_flip_rotate90_swaps_dimensions() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 40, 20);
    pic.rotate_flip(Rotate::Rotate90, Flip::None);
    assert_eq!((pic.width(), pic.height()), (20, 40));
    // Clockwise: the top-left pixel ends up top-right.
    assert_eq!(pic.current().get_pixel(19, 0).0, sample_image(40, 20).get_pixel(0, 0).0);
}

#[test]
fn rotate_flip_rotates_first_then_flips() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 40, 20);
    pic.rotate_flip(Rotate::Rotate90, Flip::Horizontal);
    // Rotated: original (0,0) at (19,0); mirrored: at (0,0).
    assert_eq!(pic.current().get_pixel(0, 0).0, sample_image(40, 20).get_pixel(0, 0).0);
}

#[test]
fn modified_false_after_load_true_after_transform_false_after_save() {
    let dir = fixture_dir();
    let path = save_sample(&dir, "a.png", 20, 20);
    let mut pic = picture::load_path(&path).unwrap();
    assert!(!pic.modified());
    pic.rotate_flip(Rotate::Rotate90, Flip::None);
    assert!(pic.modified());
    pic.save(&path, ".png", None).unwrap();
    assert!(!pic.modified());
    assert_eq!(image::image_dimensions(&path).unwrap(), (20, 20));
}

#[test]
fn crop_past_the_edge_pads_instead_of_clamping() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 40, 20);
    pic.crop(30, 10, 100, 100);
    assert_eq!((pic.width(), pic.height()), (100, 100));
    assert_eq!(pic.current().get_pixel(0, 0).0, sample_image(40, 20).get_pixel(30, 10).0);
    assert_eq!(pic.current().get_pixel(10, 0).0, [0, 0, 0, 0]);
}

#[test]
fn crop_empty_is_a_no_op() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 40, 20);
    pic.crop(5, 5, 0, 10);
    pic.crop(5, 5, 10, 0);
    assert_eq!((pic.width(), pic.height()), (40, 20));
    assert!(!pic.modified());
}

#[test]
fn crop_pads_with_transparency() {
    let red = image::Rgba([255, 0, 0, 255]);
    let mut pic = picture::load_from_rgba(image::RgbaImage::from_pixel(4, 4, red));
    pic.crop(-2, -1, 8, 6);
    assert_eq!((pic.width(), pic.height()), (8, 6));
    assert_eq!(pic.current().get_pixel(0, 0).0, [0, 0, 0, 0]);
    assert_eq!(*pic.current().get_pixel(2, 1), red);
    assert_eq!(*pic.current().get_pixel(5, 4), red);
    assert_eq!(pic.current().get_pixel(6, 5).0, [0, 0, 0, 0]);
    assert!(pic.modified());
}

#[test]
fn crop_outside_is_all_transparent() {
    let mut pic = picture::load_from_rgba(image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255])));
    pic.crop(10, 10, 3, 3);
    assert_eq!((pic.width(), pic.height()), (3, 3));
    assert!(pic.current().pixels().all(|p| p.0 == [0, 0, 0, 0]));
}

#[test]
fn crop_pads_every_frame_of_an_animation() {
    let dir = fixture_dir();
    let src = dir.path().join("anim.gif");
    let mut enc = image::codecs::gif::GifEncoder::new(std::fs::File::create(&src).unwrap());
    for i in 0..2 {
        enc.encode_frame(image::Frame::from_parts(image::RgbaImage::from_pixel(4, 4, anim_color(i)), 0, 0, image::Delay::from_numer_denom_ms(50, 1))).unwrap();
    }
    drop(enc);
    let mut pic = picture::load_path(&src).unwrap();
    assert!(pic.is_animated());
    pic.crop(-1, -1, 6, 6);
    for f in pic.frames() {
        assert_eq!(f.pixels.dimensions(), (6, 6));
        assert_eq!(f.pixels.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert_eq!(f.pixels.get_pixel(1, 1).0[3], 255);
    }
}

#[test]
fn select_icon_size_keeps_transforms_on_the_frame_they_were_applied_to() {
    let dir = fixture_dir();
    let mut pic = picture::load_path(&save_ico(&dir, "t.ico", &[(256, 256), (16, 16)])).unwrap();
    pic.crop(0, 0, 100, 40);
    assert_eq!(pic.width(), 100);
    pic.select_icon_size(1);
    assert_eq!(pic.width(), 16);
    pic.select_icon_size(0);
    assert_eq!((pic.width(), pic.height()), (100, 40));
}

#[test]
fn save_lower_quality_produces_smaller_file() {
    let dir = fixture_dir();
    // Noisy picture so quality actually matters.
    let noisy = image::RgbaImage::from_fn(128, 128, |x, y| image::Rgba([((x * 7) ^ (y * 13)) as u8, (x * y) as u8, (x * 31 + y * 17) as u8, 255]));
    let path = dir.path().join("n.png");
    noisy.save(&path).unwrap();
    let mut pic = picture::load_path(&path).unwrap();
    for ext in [".jpg", ".webp"] {
        let (lo, hi) = (dir.path().join(format!("lo{ext}")), dir.path().join(format!("hi{ext}")));
        pic.save(&lo, ext, Some(10)).unwrap();
        pic.save(&hi, ext, Some(100)).unwrap();
        let (lo_len, hi_len) = (std::fs::metadata(&lo).unwrap().len(), std::fs::metadata(&hi).unwrap().len());
        assert!(lo_len < hi_len, "{ext}: {lo_len} !< {hi_len}");
    }
}

#[test]
fn save_unknown_type_is_unsupported() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 8, 8);
    let target = dir.path().join("a.xyz");
    assert!(matches!(pic.save(&target, ".xyz", None), Err(SaveError::UnsupportedFormat(_))));
    assert!(!target.exists());
}

#[test]
fn save_accepts_non_canonical_extension_spellings() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 8, 4);
    for (ext, format) in [(".PNG", image::ImageFormat::Png), (".JPEG", image::ImageFormat::Jpeg), (".tif", image::ImageFormat::Tiff)] {
        let path = dir.path().join(format!("out{ext}"));
        pic.save(&path, ext, None).unwrap_or_else(|e| panic!("{ext}: {e}"));
        assert_eq!(image::guess_format(&std::fs::read(&path).unwrap()).unwrap(), format, "{ext}");
    }
}

#[test]
fn save_jpeg_without_quality_means_100() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 32, 32);
    let (none, hundred) = (dir.path().join("none.jpg"), dir.path().join("hundred.jpg"));
    pic.save(&none, ".jpg", None).unwrap();
    pic.save(&hundred, ".jpg", Some(100)).unwrap();
    assert_eq!(std::fs::read(&none).unwrap(), std::fs::read(&hundred).unwrap());
}

#[test]
fn save_round_trips_every_save_type() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 40, 20);
    for ext in SAVE_FILE_TYPES {
        let path = dir.path().join(format!("out{ext}"));
        pic.save(&path, ext, None).unwrap();
        let back = picture::load_path(&path).unwrap_or_else(|e| panic!("{ext}: {e}"));
        assert_eq!((back.width(), back.height()), (40, 20), "{ext}");
    }
}

#[test]
fn failed_save_keeps_original_file() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 8, 8);
    pic.rotate_flip(Rotate::Rotate90, Flip::None);
    // Target is a directory: the final replace must fail.
    let target = dir.path().join("target.png");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"x").unwrap();
    assert!(pic.save(&target, ".png", None).is_err());
    assert!(pic.modified());
    assert!(target.join("keep.txt").exists());
    let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names.len(), 2, "temp file left behind: {names:?}");
}

#[test]
fn failed_replace_leaves_original_bytes_intact() {
    let dir = fixture_dir();
    let path = save_sample(&dir, "a.png", 8, 8);
    let before = std::fs::read(&path).unwrap();
    let mut pic = picture::load_path(&path).unwrap();
    pic.crop(0, 0, 4, 4);
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&path, perms.clone()).unwrap();
    let result = pic.save(&path, ".png", None);
    #[allow(clippy::permissions_set_readonly_false)] // Windows-only crate: the Unix world-writable concern does not apply
    perms.set_readonly(false);
    std::fs::set_permissions(&path, perms).unwrap();
    assert!(result.is_err());
    assert!(pic.modified());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "temp file left behind");
}

#[test]
fn save_webp_over_size_limit_is_an_error_not_a_panic() {
    let dir = fixture_dir();
    let mut pic = picture::load_from_rgba(image::RgbaImage::new(16384, 1));
    let path = dir.path().join("big.webp");
    assert!(matches!(pic.save(&path, ".webp", None), Err(SaveError::Encode(_))));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn save_animated_webp_over_size_limit_is_an_error_not_a_panic() {
    let dir = fixture_dir();
    let src = dir.path().join("wide.gif");
    let mut enc = image::codecs::gif::GifEncoder::new(std::fs::File::create(&src).unwrap());
    for i in 0..2 {
        enc.encode_frame(image::Frame::from_parts(image::RgbaImage::from_pixel(16384, 1, anim_color(i)), 0, 0, image::Delay::from_numer_denom_ms(50, 1))).unwrap();
    }
    drop(enc);
    let mut pic = picture::load_path(&src).unwrap();
    assert!(pic.is_animated());
    let path = dir.path().join("big.webp");
    assert!(matches!(pic.save(&path, ".webp", None), Err(SaveError::Encode(_))));
    assert!(!path.exists());
}

#[test]
fn save_overwrites_existing_file() {
    let dir = fixture_dir();
    let path = save_sample(&dir, "a.png", 8, 8);
    let mut pic = picture::load_path(&path).unwrap();
    pic.crop(0, 0, 4, 4);
    pic.save(&path, ".png", None).unwrap();
    assert_eq!(image::image_dimensions(&path).unwrap(), (4, 4));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn save_to_unicode_path() {
    let dir = fixture_dir();
    let mut pic = load(&dir, "a.png", 8, 8);
    let path = dir.path().join("été 日本.webp");
    pic.save(&path, ".webp", Some(80)).unwrap();
    assert_eq!(picture::load_path(&path).unwrap().width(), 8);
}

#[test]
fn svg_edits_drop_the_vector_and_keep_display_units() {
    let dir = fixture_dir();
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="200"><rect width="400" height="200" fill="red"/></svg>"#;
    let mut pic = picture::load_path(&write_bytes(&dir, "e.svg", svg)).unwrap();
    assert_eq!((pic.width(), pic.height()), (1024, 512));
    pic.rotate_flip(Rotate::Rotate90, Flip::None);
    assert_eq!(pic.display_size(), (200, 400));
    assert!(pic.vector().is_none());
    assert!(pic.scalable());
    assert_eq!((pic.width(), pic.height()), (512, 1024));
    pic.crop(0, 0, 256, 512);
    assert_eq!(pic.display_size(), (100, 200));
    assert_eq!(pic.dimensions_string(), "100 x 200");
}

#[test]
fn svg_crop_with_padding_scales_display_units() {
    let dir = fixture_dir();
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="200"><rect width="400" height="200" fill="red"/></svg>"#;
    let mut pic = picture::load_path(&write_bytes(&dir, "p.svg", svg)).unwrap();
    assert_eq!((pic.width(), pic.height()), (1024, 512));
    pic.crop(-256, -128, 1536, 768);
    assert_eq!((pic.width(), pic.height()), (1536, 768));
    assert_eq!(pic.display_size(), (600, 300));
}
