//! Sharp overlay of a vector picture: the visible part is rendered at the screen's physical resolution off the UI thread.

use crate::image_host::{Buffer, buffer_of};
use crate::viewport::{self, View};
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc;
use viewer_core::picture::VectorSource;

/// x, y, w, h in image (display) units.
pub type Part = (f32, f32, f32, f32);

pub struct Request {
    /// Host token at request time: a result for another picture is dropped.
    pub token: u64,
    pub id: u64,
    pub source: VectorSource,
    pub part: Part,
    pub size: (u32, u32),
    pub px_per_unit: f32,
}

/// The visible part, its size in physical px (capped by the physical view, so memory never grows with the zoom) and physical px per unit.
/// The part is widened to whole physical pixels of the view, so the render is placed pixel for pixel instead of resampled.
pub fn plan(v: View, image: (u32, u32), view: (f32, f32), scale_factor: f32) -> Option<(Part, (u32, u32), f32)> {
    let visible = viewport::visible_part(v, image, view)?;
    let (rx, ry, rw, rh) = viewport::part_rect(v, image, view, visible);
    let (ix, iy, _, _) = viewport::image_rect(v, image, view);
    let k = v.zoom * scale_factor;
    // Physical start and length on one axis, snapped outward and kept inside the physical view.
    let snap = |pos: f32, len: f32, view: f32| {
        let limit = (view * scale_factor).ceil().max(1.0);
        let from = (pos * scale_factor).floor().clamp(0.0, limit - 1.0);
        let to = ((pos + len) * scale_factor).ceil().clamp(from + 1.0, limit);
        (from, to - from)
    };
    let ((x, w), (y, h)) = (snap(rx, rw, view.0), snap(ry, rh, view.1));
    let part = ((x / scale_factor - ix) / v.zoom, (y / scale_factor - iy) / v.zoom, w / k, h / k);
    Some((part, (w as u32, h as u32), k))
}

/// A render is shown only for the picture still displayed and the latest request.
pub fn accept(current_token: u64, latest_id: u64, token: u64, id: u64) -> bool {
    current_token == token && latest_id == id
}

/// Renders on one long-lived thread; a request queued behind a running render is replaced by a newer one (like `document::Loader`).
pub struct Worker {
    jobs: mpsc::Sender<Request>,
}

impl Worker {
    /// `deliver` gets None when the render failed, so the host can retry that view.
    pub fn new(deliver: impl Fn(u64, u64, Part, Option<Buffer>) + Send + 'static) -> Self {
        let (jobs, queue) = mpsc::channel::<Request>();
        let spawned = std::thread::Builder::new().name("overlay".into()).spawn(move || {
            while let Ok(job) = queue.recv() {
                let job = queue.try_iter().last().unwrap_or(job);
                // A resvg panic must not kill the worker: the overlay would then never update again.
                let rendered = panic::catch_unwind(AssertUnwindSafe(|| job.source.render(job.size.0, job.size.1, job.px_per_unit, (job.part.0, job.part.1)))).ok().flatten();
                deliver(job.token, job.id, job.part, rendered.map(|pixels| buffer_of(&pixels)));
            }
        });
        if let Err(e) = spawned {
            eprintln!("cannot start the overlay thread: {e}");
        }
        Self { jobs }
    }

    pub fn request(&self, request: Request) {
        // Fails only when the worker could not start: the base raster then stays on screen.
        let _ = self.jobs.send(request);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn plan_covers_the_visible_part_at_physical_size() {
        let v = View { zoom: 2.0, offset_x: 200.0, offset_y: 100.0 };
        let (part, size, k) = plan(v, (2000, 1500), (800.0, 600.0), 1.5).unwrap();
        assert_eq!(part, (100.0, 50.0, 400.0, 300.0));
        assert_eq!(size, (1200, 900));
        assert_eq!(k, 3.0);
        assert!(plan(v, (2000, 1500), (0.0, 0.0), 1.0).is_none());
    }

    #[test]
    fn plan_snaps_to_physical_pixels() {
        let (v, image, view, sf) = (View { zoom: 1.37, offset_x: 13.3, offset_y: 7.9 }, (2000, 1500), (800.0, 600.0), 1.25);
        let (part, size, _) = plan(v, image, view, sf).unwrap();
        let (x, y, w, h) = crate::viewport::part_rect(v, image, view, part);
        for n in [x * sf, y * sf, w * sf, h * sf] {
            assert!((n - n.round()).abs() < 1e-3, "{n}");
        }
        assert_eq!(size, ((w * sf).round() as u32, (h * sf).round() as u32));
        // Centered on an axis (image smaller than the view): the fractional image position is snapped too.
        let (v, image) = (View { zoom: 1.37, offset_x: 0.0, offset_y: 0.0 }, (333, 222));
        let (part, size, _) = plan(v, image, view, sf).unwrap();
        let (x, y, w, h) = crate::viewport::part_rect(v, image, view, part);
        for n in [x * sf, y * sf, w * sf, h * sf] {
            assert!((n - n.round()).abs() < 1e-3, "{n}");
        }
        assert_eq!(size, ((w * sf).round() as u32, (h * sf).round() as u32));
    }

    #[test]
    fn late_results_are_dropped() {
        assert!(accept(3, 7, 3, 7));
        assert!(!accept(3, 7, 3, 6)); // view moved since
        assert!(!accept(4, 7, 3, 7)); // other picture shown
    }

    #[test]
    fn worker_delivers_the_latest_request() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.svg");
        std::fs::write(&path, br#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="200"><rect width="400" height="200" fill="red"/></svg>"#).expect("write");
        let picture = viewer_core::picture::load_path(&path).expect("load");
        let source = picture.vector().expect("vector").clone();
        let (tx, rx) = mpsc::channel();
        let worker = Worker::new(move |token, id, part, buffer| {
            let buffer = buffer.expect("rendered");
            let _ = tx.send((token, id, part, buffer.width(), buffer.height()));
        });
        for id in 1..=3 {
            worker.request(Request {
                token: 9,
                id,
                source: source.clone(),
                part: (0.0, 0.0, 400.0, 200.0),
                size: (300 + id as u32, 150),
                px_per_unit: 0.75,
            });
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got = Vec::new();
        while got.last().is_none_or(|d: &(u64, u64, _, u32, u32)| d.1 != 3) {
            let left = deadline.saturating_duration_since(Instant::now());
            got.push(rx.recv_timeout(left).expect("id 3 delivered in time"));
        }
        let last = got.last().copied().unwrap();
        assert_eq!((last.0, last.1, last.3, last.4), (9, 3, 303, 150));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err(), "nothing after the latest");
    }
}
