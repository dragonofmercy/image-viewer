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

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, &b| (0..8).fold(crc ^ u32::from(b), |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())))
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
fn animated_png_is_partial() {
    let dir = fixture_dir();
    let still = save_sample(&dir, "still.png", 4, 3);
    assert!(!picture::load_path(&still).unwrap().partial());
    // acTL (2 frames, endless) right after the signature and IHDR.
    let mut bytes = std::fs::read(&still).unwrap();
    let body = [&b"acTL"[..], &2u32.to_be_bytes(), &0u32.to_be_bytes()].concat();
    let chunk = [&8u32.to_be_bytes()[..], &body, &crc32(&body).to_be_bytes()].concat();
    bytes.splice(33..33, chunk);
    assert!(picture::load_path(&write_bytes(&dir, "anim.png", &bytes)).unwrap().partial());
}
