mod support;

use support::*;
use viewer_core::picture::{self, Flip, Rotate};

/// Little-endian TIFF with `pages` 1x1 gray pages sharing the pixel at offset 8.
fn tiff_with_pages(pages: u32) -> Vec<u8> {
    let tags: [(u16, u16, u32); 9] = [(256, 3, 1), (257, 3, 1), (258, 3, 8), (259, 3, 1), (262, 3, 1), (273, 4, 8), (277, 3, 1), (278, 3, 1), (279, 4, 1)];
    let ifd_len = 2 + 12 * tags.len() as u32 + 4;
    let mut out = [&b"II*\0"[..], &10u32.to_le_bytes(), &[128, 0]].concat();
    for page in 1..=pages {
        out.extend((tags.len() as u16).to_le_bytes());
        for (tag, kind, value) in tags {
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(1u32.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.extend(if page < pages { 10 + page * ifd_len } else { 0 }.to_le_bytes());
    }
    out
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
fn animated_png_plays_and_is_partial() {
    let dir = fixture_dir();
    assert!(!picture::load_path(&save_sample(&dir, "still.png", 4, 3)).unwrap().partial());
    let mut pic = picture::load_path(&save_animated_png(&dir, "anim.png", 3, 70, false)).unwrap();
    assert!(pic.is_animated() && pic.partial());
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
    assert!(!picture::load_path(&save_animated_png(&dir, "one.png", 1, 70, false)).unwrap().is_animated());
}
