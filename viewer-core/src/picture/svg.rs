use std::path::Path;
use std::sync::{Arc, OnceLock};

use image::RgbaImage;
use resvg::{tiny_skia, usvg};

use super::LoadError;

const SVG_BASE_RASTER_SIZE: f32 = 1024.0;

fn system_fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

/// A parsed SVG that can be re-rendered at any scale. `display` is the size in SVG units, rounded to whole pixels.
#[derive(Clone)]
pub struct VectorSource {
    tree: Arc<usvg::Tree>,
    pub(super) display: (u32, u32),
}

impl VectorSource {
    /// Renders `width x height` pixels where pixel (px, py) shows display-unit point `origin + (px, py) / px_per_unit`. Straight alpha.
    pub fn render(&self, width: u32, height: u32, px_per_unit: f32, origin: (f32, f32)) -> Option<RgbaImage> {
        let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
        let size = self.tree.size();
        // Display units are the rounded SVG size, so each axis carries its own ratio to SVG units.
        let (sx, sy) = (size.width() / self.display.0 as f32, size.height() / self.display.1 as f32);
        let k = px_per_unit;
        let transform = tiny_skia::Transform::from_row(k / sx, 0.0, 0.0, k / sy, -origin.0 * k, -origin.1 * k);
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        demultiplied(&pixmap)
    }
}

fn demultiplied(pixmap: &tiny_skia::Pixmap) -> Option<RgbaImage> {
    let mut bytes = Vec::with_capacity(pixmap.data().len());
    bytes.extend(pixmap.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }));
    RgbaImage::from_raw(pixmap.width(), pixmap.height(), bytes)
}

/// Parses an SVG and rasters it with its longest edge at SVG_BASE_RASTER_SIZE (up or down); the tree is kept for sharp re-renders.
pub(crate) fn load_svg(path: &Path) -> Result<(RgbaImage, VectorSource), LoadError> {
    let data = std::fs::read(path)?;
    let options = usvg::Options {
        resources_dir: path.parent().map(Path::to_path_buf),
        fontdb: system_fonts(),
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(&data, &options).map_err(|e| LoadError::Decode(e.to_string()))?;

    let size = tree.size();
    let (w, h) = (size.width(), size.height());
    if w <= 0.0 || h <= 0.0 {
        return Err(LoadError::Decode("SVG has no drawable area".into()));
    }

    let scale = (SVG_BASE_RASTER_SIZE / w).min(SVG_BASE_RASTER_SIZE / h);
    let (width, height) = (((w * scale) as u32).max(1), ((h * scale) as u32).max(1));
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or_else(|| LoadError::Decode("cannot allocate SVG raster".into()))?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let raster = demultiplied(&pixmap).ok_or_else(|| LoadError::Decode("SVG raster size mismatch".into()))?;
    let display = (w.round().max(1.0) as u32, h.round().max(1.0) as u32);
    Ok((raster, VectorSource { tree: Arc::new(tree), display }))
}
