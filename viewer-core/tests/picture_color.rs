mod support;

use image::{Rgba, RgbaImage};
use moxcms::ColorProfile;
use support::*;
use viewer_core::picture;

const RAW: [u8; 4] = [200, 100, 100, 255];

fn p3_png(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let icc = ColorProfile::new_display_p3().encode().unwrap();
    png_with_metadata(dir, "p3.png", &RgbaImage::from_pixel(8, 6, Rgba(RAW)), &exif_block("TestCam", 1), &icc)
}

#[test]
fn wide_gamut_is_shown_and_copied_in_srgb() {
    let dir = fixture_dir();
    let pic = picture::load_path(&p3_png(&dir)).unwrap();
    assert_eq!(pic.current().get_pixel(0, 0).0, RAW);
    let shown = pic.current_srgb().get_pixel(0, 0).0;
    assert!(shown[0] > 205 && shown[1] < 100, "{shown:?}");
    assert_eq!(pic.bgra_pixels().0[..4], [shown[2], shown[1], shown[0], 255]);
}

#[test]
fn save_keeps_the_profile_or_converts() {
    let dir = fixture_dir();
    let mut pic = picture::load_path(&p3_png(&dir)).unwrap();
    let shown = pic.current_srgb().get_pixel(0, 0).0;
    let close = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 4);
    for ext in [".png", ".tiff", ".bmp", ".tga", ".gif", ".jxl"] {
        let out = dir.path().join(format!("out{ext}"));
        pic.save(&out, ext, None).unwrap();
        let back = picture::load_path(&out).unwrap();
        assert_eq!(back.icc_profile().is_some(), [".png", ".tiff"].contains(&ext), "{ext}");
        let raw = back.current().get_pixel(0, 0).0;
        assert!(close(raw, if back.icc_profile().is_some() { RAW } else { shown }), "{ext}: {raw:?}");
        assert!(close(back.current_srgb().get_pixel(0, 0).0, shown), "{ext}");
    }
}
