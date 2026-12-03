# Patched dependencies

Copies of crates.io crates with a local change, wired through `[patch.crates-io]` in the workspace `Cargo.toml`. On a Slint upgrade, copy the new crate version from the cargo registry and re-apply the change, or the build keeps the old version.

| Crate | Version | Change |
|-------|---------|--------|
| `i-slint-renderer-skia` | 1.19.0 | `itemrenderer.rs`, `draw_glyph_run`: `set_subpixel(false)` and `set_hinting(Normal)`, glyphs on whole pixels as DirectWrite draws them; dark text on a light background was blurred. |
