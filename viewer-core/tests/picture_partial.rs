mod support;

use support::*;
use viewer_core::picture::{self, Flip, Rotate};

/// TIFF with `pages` 1x1 gray pages.
fn tiff_with_pages(pages: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let mut enc = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
    for _ in 0..pages {
        enc.write_image::<tiff::encoder::colortype::Gray8>(1, 1, &[128]).unwrap();
    }
    out.into_inner()
}

#[test]
fn multi_page_tiff_is_partial_until_saved() {
    let dir = fixture_dir();
    assert!(!picture::load_path(&write_bytes(&dir, "one.tiff", &tiff_with_pages(1))).unwrap().partial());
    let mut pic = picture::load_path(&write_bytes(&dir, "two.tiff", &tiff_with_pages(2))).unwrap();
    assert!(pic.partial());
    pic.rotate_flip(Rotate::Rotate90, Flip::None);
    assert!(pic.partial());
    // The saved copy holds everything the picture has: the next save may overwrite it.
    pic.save(&dir.path().join("copy.tiff"), ".tiff", None).unwrap();
    assert!(!pic.partial());
}

#[test]
fn animated_png_plays_and_saves() {
    let dir = fixture_dir();
    assert!(!picture::load_path(&save_sample(&dir, "still.png", 4, 3)).unwrap().partial());
    let mut pic = picture::load_path(&save_animated_png(&dir, "anim.png", 3, 70, false)).unwrap();
    assert!(pic.is_animated() && !pic.partial());
    let frames: Vec<_> = pic.frames().iter().map(|f| (f.delay_ms, *f.pixels.get_pixel(7, 5))).collect();
    assert_eq!(frames, (0..3).map(|i| (70, anim_color(i))).collect::<Vec<_>>());
    // Saved as GIF, the animation survives.
    let gif = dir.path().join("out.gif");
    pic.save(&gif, ".gif", None).unwrap();
    assert_eq!(picture::load_path(&gif).unwrap().frames().len(), 3);
}

#[test]
fn sixteen_bit_animated_png_is_shown_still_and_partial() {
    let dir = fixture_dir();
    let pic = picture::load_path(&save_animated_png(&dir, "deep.png", 2, 70, true)).unwrap();
    assert!(!pic.is_animated() && pic.partial());
    assert_eq!(*pic.current().get_pixel(0, 0), anim_color(0));
}

#[test]
fn animated_png_with_one_frame_is_still() {
    let dir = fixture_dir();
    let pic = picture::load_path(&save_animated_png(&dir, "one.png", 1, 70, false)).unwrap();
    assert!(!pic.is_animated() && !pic.partial());
}
