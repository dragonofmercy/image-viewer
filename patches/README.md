# Patched dependencies

Copies of crates.io crates with a local change, wired through `[patch.crates-io]` in the workspace `Cargo.toml`. On a Slint upgrade, copy the new crate version from the cargo registry and re-apply the change: otherwise cargo only warns that the patch is unused and the change is silently lost.

| Crate | Version | Change |
|-------|---------|--------|
| `i-slint-renderer-skia` | 1.19.0 | LCD (ClearType-like) text, as grayscale antialiasing blurred dark text on a light background: `itemrenderer.rs`, `draw_glyph_run`, `set_edging(SubpixelAntiAlias)`; `software_surface.rs`, `wrap_pixels` gets `SurfaceProps` with `PixelGeometry::RGBH`. |
