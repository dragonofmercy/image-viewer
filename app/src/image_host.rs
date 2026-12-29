//! View controller of the image area: owns the `View` (zoom and offset), the display pyramid, and pushes the result to the Slint properties.
//!
//! Interface for the loading and editing tasks: `ImageHost::new(&ui)`, `show(&Picture)` (displays at the fit zoom), `clear()`, `fit()`, `fit_after_resize()`.
//! Zoom and pan callbacks (wheel, drag, resize, `Commands.adjust/zoom-full/zoom-in/zoom-out`) are registered by `new`; `set_locked` turns
//! them off for the cropper.

use crate::crop::Bounds;
use crate::overlay::{self, Part, Request};
use crate::viewport::{self, View};
use crate::{AppState, Commands, CropLayout, MainWindow};
use image::{ImageBuffer, Rgba, RgbaImage, imageops};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, SharedString};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use viewer_core::picture::{Picture, VectorSource};

/// Renderer image side limit: a level above it is never uploaded.
const MAX_TEXTURE: u32 = 16384;
/// Levels stop once the longest edge is at or under this.
const LEVEL_STOP: u32 = 1024;

pub type Buffer = SharedPixelBuffer<Rgba8Pixel>;

/// A copy of `pixels` in the form Slint displays.
pub fn buffer_of(pixels: &RgbaImage) -> Buffer {
    Buffer::clone_from_slice(pixels.as_raw(), pixels.width(), pixels.height())
}

/// Like `buffer_of` for `pixels`, a frame of `picture`, converted to sRGB when its profile asks for it.
pub fn srgb_buffer(picture: &Picture, pixels: &RgbaImage) -> Buffer {
    let Some(to_srgb) = picture.to_srgb() else { return buffer_of(pixels) };
    let mut buffer = Buffer::new(pixels.width(), pixels.height());
    to_srgb.convert_into(pixels, buffer.make_mut_bytes());
    buffer
}

type FullSource = Box<dyn Fn() -> Option<Buffer>>;

thread_local! {
    // Worker results come back through the event loop, which can only carry `Send` closures: they reach the host through this.
    static CURRENT: RefCell<Weak<ImageHost>> = const { RefCell::new(Weak::new()) };
}

/// Sizes of the pyramid levels: level 0 is the image, each next one halves both sides until the longest edge is <= `LEVEL_STOP`.
fn level_sizes(w: u32, h: u32) -> Vec<(u32, u32)> {
    let mut sizes = vec![(w, h)];
    while let Some(&(lw, lh)) = sizes.last()
        && lw.max(lh) > LEVEL_STOP
    {
        sizes.push(((lw / 2).max(1), (lh / 2).max(1)));
    }
    sizes
}

/// Screen px per raster px for a view zoom in display units (they differ for a scalable picture: SVG units against its raster).
fn raster_zoom(zoom: f32, display: (u32, u32), raster: (u32, u32)) -> f32 {
    if raster.0 == 0 { zoom } else { zoom * display.0 as f32 / raster.0 as f32 }
}

/// Units of the view math per logical px. Bitmaps are laid out in physical px, so 100% is one image pixel per screen pixel whatever the
/// Windows scaling; a scalable picture stays in logical px, where 100% is its declared size.
fn view_units(scalable: bool, scale_factor: f32) -> f32 {
    if scalable { 1.0 } else { scale_factor }
}

/// Logical px position of a coordinate in view units. A bitmap lands on a whole physical pixel, or it would be resampled at 100%.
fn logical_pos(pos: f32, scalable: bool, units: f32) -> f32 {
    if scalable { pos } else { pos.round() / units }
}

/// First level that fits in a texture (the last one when none does, which cannot happen for realistic sizes).
fn first_displayable(sizes: &[(u32, u32)]) -> usize {
    sizes.iter().position(|&(w, h)| w.max(h) <= MAX_TEXTURE).unwrap_or(sizes.len().saturating_sub(1))
}

/// The wanted level if built, else the nearest finer built one, else the nearest coarser built one.
fn pick_level(present: &[bool], want: usize) -> Option<usize> {
    if present.is_empty() {
        return None;
    }
    let want = want.min(present.len() - 1);
    (0..=want).rev().chain(want + 1..present.len()).find(|&i| present[i])
}

/// Level 0 can go once the pyramid is complete and a smaller level is on screen.
fn drop_full(present: &[bool], shown: Option<usize>) -> bool {
    present.iter().all(|&p| p) && shown.is_some_and(|i| i > 0)
}

/// What an overlay render was made for: view, view size (logical px) and scale factor.
type OverlayKey = (View, (f32, f32), f32);

/// Room left around the image on each side while cropping, as a fraction of the area above the panel: the selection can go there.
const CROP_MARGIN: f32 = 0.15;

/// Quiet time after the last view change before the overlay is rendered again.
const OVERLAY_DELAY: Duration = Duration::from_millis(100);

/// Smallest view (logical px) worth fitting into: a fit against a few pixels would leave a useless zoom.
const MIN_FIT_VIEW: f32 = 32.0;

fn has_area(view: (f32, f32)) -> bool {
    view.0 >= MIN_FIT_VIEW && view.1 >= MIN_FIT_VIEW
}

/// A fit asked while the view had no area (before the first layout, minimized) waits for a view with an area.
/// Returns (fit now, still pending).
fn resolve_pending(pending: bool, view: (f32, f32)) -> (bool, bool) {
    let ready = has_area(view);
    (pending && ready, pending && !ready)
}

fn premultiply(w: u32, h: u32, bytes: &[u8]) -> Option<RgbaImage> {
    let mut data = bytes.to_vec();
    for p in data.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        for c in &mut p[..3] {
            *c = ((u32::from(*c) * a + 127) / 255) as u8;
        }
    }
    RgbaImage::from_raw(w, h, data)
}

fn unpremultiply(bytes: &[u8]) -> Vec<u8> {
    let mut data = bytes.to_vec();
    for p in data.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        for c in &mut p[..3] {
            *c = (u32::from(*c) * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
        }
    }
    data
}

/// Builds levels 1.. of `sizes` from the level 0 bytes (no copy unless the image has transparency, where the chain runs premultiplied
/// to avoid dark fringes). `emit(index, buffer)` receives each level at or after `first` and returns false to stop; `stale` is checked
/// before each level and ends the build early.
fn build_levels(w: u32, h: u32, bytes: &[u8], sizes: &[(u32, u32)], first: usize, stale: &dyn Fn() -> bool, emit: &mut dyn FnMut(usize, Buffer) -> bool) {
    let Some(borrowed) = ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(w, h, bytes) else { return };
    let alpha = bytes.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
    let mut current: Option<RgbaImage> = if alpha {
        match premultiply(w, h, bytes) {
            Some(image) => Some(image),
            None => return,
        }
    } else {
        None
    };
    for (index, &(lw, lh)) in sizes.iter().enumerate().skip(1) {
        if stale() {
            return;
        }
        let next = match &current {
            Some(image) => imageops::thumbnail(image, lw, lh),
            None => imageops::thumbnail(&borrowed, lw, lh),
        };
        if index >= first {
            let buffer = if alpha {
                Buffer::clone_from_slice(&unpremultiply(next.as_raw()), next.width(), next.height())
            } else {
                Buffer::clone_from_slice(next.as_raw(), next.width(), next.height())
            };
            if stale() || !emit(index, buffer) {
                return;
            }
        }
        current = Some(next);
    }
}

#[derive(Default)]
struct State {
    /// Viewport size: display units (SVG units for a scalable picture, else the raster size).
    image: (u32, u32),
    raster: (u32, u32),
    scalable: bool,
    levels: Vec<Option<Image>>,
    shown: Option<usize>,
    view: Option<View>,
    fit_pending: bool,
    /// The last update left the image at the fit zoom: a resize then refits instead of keeping the zoom.
    fitted: bool,
}

pub struct ImageHost {
    ui: slint::Weak<MainWindow>,
    state: RefCell<State>,
    /// Incremented by each `show`/`clear`: workers and levels of an older one stop or are dropped.
    token: Arc<AtomicU64>,
    /// Wheel delta below one unit (touchpads), carried to the next event.
    wheel_rest: Cell<f32>,
    /// The cropper is open: zoom and pan do not move, a resize refits.
    locked: Cell<bool>,
    /// Copies the shown picture's pixels again: level 0 is dropped once the pyramid is built and the view does not need it, so a
    /// large image fitted in the window is held once (by the document), not twice. None when the picture is not available now.
    full: RefCell<Option<FullSource>>,
    /// Vector part of the shown picture: a sharp overlay of the visible part is rendered over the base raster.
    vector: RefCell<Option<VectorSource>>,
    overlay_worker: overlay::Worker,
    overlay_timer: slint::Timer,
    /// Id of the latest overlay request: an older render is dropped.
    latest_id: Cell<u64>,
    /// What the latest request was for, so an unchanged view is not rendered twice.
    requested: Cell<Option<OverlayKey>>,
    /// The overlay on screen: its part (image units) and what it was rendered for.
    overlay: Cell<Option<(Part, OverlayKey)>>,
}

impl ImageHost {
    pub fn new(ui: &MainWindow) -> Rc<Self> {
        let host = Rc::new(Self {
            ui: ui.as_weak(),
            state: RefCell::default(),
            token: Arc::new(AtomicU64::new(0)),
            wheel_rest: Cell::new(0.0),
            locked: Cell::new(false),
            full: RefCell::new(None),
            vector: RefCell::new(None),
            overlay_worker: overlay::Worker::new(|token, id, part, buffer| {
                // Fails only once the event loop is gone: nothing left to show the render in.
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(host) = CURRENT.with(|c| c.borrow().upgrade()) {
                        host.overlay_arrived(token, id, part, buffer);
                    }
                });
            }),
            overlay_timer: slint::Timer::default(),
            latest_id: Cell::new(0),
            requested: Cell::new(None),
            overlay: Cell::new(None),
        });
        CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&host));
        let h = host.clone();
        ui.on_view_wheel(move |delta, x, y| {
            if h.locked.get() {
                return;
            }
            let total = h.wheel_rest.get() + delta;
            let whole = total.trunc();
            h.wheel_rest.set(total - whole);
            if whole != 0.0 {
                let units = h.units();
                h.update(|v, image, view, max| viewport::wheel(v, whole as i32, (x * units, y * units), image, view, max));
            }
        });
        let h = host.clone();
        ui.on_view_drag(move |dx, dy| {
            let units = h.units();
            h.unlocked_update(|v, image, view, max| viewport::pan(v, dx * units, dy * units, image, view, max));
        });
        let h = host.clone();
        ui.on_view_resized(move || h.resized());
        let commands = ui.global::<Commands>();
        let h = host.clone();
        commands.on_adjust(move || {
            if !h.locked.get() {
                h.fit();
            }
        });
        let h = host.clone();
        commands.on_zoom_full(move || h.unlocked_update(|_, image, view, max| viewport::centered(1.0, image, view, max)));
        let h = host.clone();
        commands.on_zoom_in(move || h.unlocked_update(|v, image, view, max| viewport::step(v, 0.1, image, view, max)));
        let h = host.clone();
        commands.on_zoom_out(move || h.unlocked_update(|v, image, view, max| viewport::step(v, -0.1, image, view, max)));
        host
    }

    /// Sets where level 0 is copied from again after it was dropped (see `full`).
    pub fn set_full_source(&self, source: impl Fn() -> Option<Buffer> + 'static) {
        *self.full.borrow_mut() = Some(Box::new(source));
    }

    /// Locks zoom and pan while the cropper is open (the controller sets it from the document state). A change refits: while locked
    /// the image fits above the cropper panel (`CropLayout.bottom-inset`) with `CROP_MARGIN` of room, unlocked the whole view again.
    pub fn set_locked(&self, locked: bool) {
        if self.locked.replace(locked) != locked {
            self.fit();
        }
    }

    /// `view_units` of the shown picture.
    fn units(&self) -> f32 {
        let scale = self.ui.upgrade().map_or(1.0, |ui| ui.window().scale_factor());
        view_units(self.state.borrow().scalable, scale)
    }

    /// Current zoom in logical px per raster px (not display unit), 1.0 without an image.
    pub fn zoom(&self) -> f32 {
        let units = self.units();
        let s = self.state.borrow();
        s.view.map_or(1.0, |v| raster_zoom(v.zoom, s.image, s.raster) / units)
    }

    /// Where the crop selection may go, in raster pixels: the area above the cropper panel, and at least the image.
    pub fn crop_bounds(&self) -> Bounds {
        let Some(ui) = self.ui.upgrade() else { return Bounds::image((0, 0)) };
        let ((ox, oy), view_size) = self.area(&ui);
        let above = self.above_panel(&ui);
        let s = self.state.borrow();
        let Some(view) = s.view else { return Bounds::image(s.raster) };
        let (x, y, _, _) = viewport::image_rect(view, s.image, view_size);
        let (x, y, zoom) = (ox + x, oy + y, raster_zoom(view.zoom, s.image, s.raster));
        let (w, h) = (s.raster.0.max(1) as f32, s.raster.1.max(1) as f32);
        Bounds {
            x0: (-x / zoom).min(0.0),
            y0: (-y / zoom).min(0.0),
            x1: ((above.0 - x) / zoom).max(w),
            y1: ((above.1 - y) / zoom).max(h),
        }
    }

    /// A user zoom or pan: ignored while locked.
    fn unlocked_update(&self, next: impl FnOnce(View, (u32, u32), (f32, f32), f32) -> View) {
        if !self.locked.get() {
            self.update(next);
        }
    }

    /// Displays `picture` at the fit zoom. Smaller levels are built on a worker thread and attached when ready.
    pub fn show(&self, picture: &Picture) {
        *self.vector.borrow_mut() = picture.vector().cloned();
        self.show_with(srgb_buffer(picture, picture.current()), picture.display_size(), picture.scalable(), true);
    }

    /// Like `show` for a picture that will be played: level 0 only, so `set_frame` can swap the pixels without a pyramid to rebuild.
    pub fn show_animated(&self, picture: &Picture) {
        *self.vector.borrow_mut() = None;
        self.show_with(srgb_buffer(picture, picture.current()), picture.display_size(), false, false);
    }

    /// Replaces the displayed pixels of an animated picture, keeping zoom and offsets. Ignored when the size differs from the shown image.
    pub fn set_frame(&self, pixels: Buffer) {
        let mut s = self.state.borrow_mut();
        if s.raster != (pixels.width(), pixels.height()) || s.levels.len() != 1 {
            return;
        }
        let image = Image::from_rgba8(pixels);
        s.levels[0] = Some(image.clone());
        s.shown = Some(0);
        drop(s);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_view_source(image);
        }
    }

    /// `buffer` is shared by level 0 and the pyramid worker (reference counted).
    fn show_with(&self, buffer: Buffer, display: (u32, u32), scalable: bool, pyramid: bool) {
        let (w, h) = (buffer.width(), buffer.height());
        if w == 0 || h == 0 {
            return self.clear();
        }
        self.drop_overlay();
        let sizes = if pyramid { level_sizes(w, h) } else { vec![(w, h)] };
        let first = first_displayable(&sizes);
        let mut levels = vec![None; sizes.len()];
        if first == 0 {
            levels[0] = Some(Image::from_rgba8(buffer.clone()));
        } else if let Some(ui) = self.ui.upgrade() {
            // Level 0 is not displayable: do not keep the previous image stretched until the first level arrives.
            ui.set_view_source(Image::default());
        }
        let token = self.token.fetch_add(1, Ordering::SeqCst) + 1;
        *self.state.borrow_mut() = State {
            image: display,
            raster: (w, h),
            scalable,
            levels,
            ..State::default()
        };
        self.fit();
        if sizes.len() > 1 {
            let latest = self.token.clone();
            std::thread::spawn(move || {
                let stale = || latest.load(Ordering::SeqCst) != token;
                let mut emit = |index: usize, level: Buffer| {
                    slint::invoke_from_event_loop(move || {
                        if let Some(host) = CURRENT.with(|c| c.borrow().upgrade()) {
                            host.attach(token, index, level);
                        }
                    })
                    .is_ok()
                };
                build_levels(w, h, buffer.as_bytes(), &sizes, first, &stale, &mut emit);
            });
        }
    }

    /// Removes the image and resets the zoom indicators.
    pub fn clear(&self) {
        self.token.fetch_add(1, Ordering::SeqCst);
        *self.vector.borrow_mut() = None;
        self.drop_overlay();
        *self.state.borrow_mut() = State::default();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_view_source(Image::default());
            ui.set_view_w(0.0);
            ui.set_view_h(0.0);
            let app = ui.global::<AppState>();
            app.set_zoom_text("100%".into());
            app.set_show_adjust(false);
        }
    }

    /// Zoom to fit the view at offset 0. With a view that has no area yet, the fit is applied at the first resize that gives it one.
    pub fn fit(&self) {
        if let Some(ui) = self.ui.upgrade() {
            self.state.borrow_mut().fit_pending = !has_area((ui.get_view_width(), ui.get_view_height()));
        }
        self.update(|_, image, view, _| View {
            zoom: viewport::fit_zoom(image, view, false),
            offset_x: 0.0,
            offset_y: 0.0,
        });
    }

    /// Fits at the next resize of the view: after a window state change (fullscreen) the view gets its new size only once the
    /// native resize events, queued behind the current handler, have been processed.
    pub fn fit_after_resize(&self) {
        self.state.borrow_mut().fit_pending = true;
    }

    fn resized(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (fit_now, pending) = resolve_pending(self.state.borrow().fit_pending, (ui.get_view_width(), ui.get_view_height()));
        self.state.borrow_mut().fit_pending = pending;
        // The cropper keeps the image fitted: its selection is in image pixels, so the overlay follows. A fitted image follows the window.
        if fit_now || self.locked.get() || self.state.borrow().fitted { self.fit() } else { self.update(viewport::clamp) }
    }

    fn attach(&self, token: u64, index: usize, buffer: Buffer) {
        if self.token.load(Ordering::SeqCst) != token {
            return;
        }
        {
            let mut s = self.state.borrow_mut();
            if index >= s.levels.len() {
                return;
            }
            s.levels[index] = Some(Image::from_rgba8(buffer));
            s.shown = None;
        }
        self.update(|v, _, _, _| v);
    }

    /// The area the image is placed in (view units, see `view_units`): its top-left corner in the view and its size. While locked, the part above the
    /// cropper panel less `CROP_MARGIN` on each side.
    fn area(&self, ui: &MainWindow) -> ((f32, f32), (f32, f32)) {
        if !self.locked.get() {
            let units = self.units();
            return ((0.0, 0.0), (ui.get_view_width() * units, ui.get_view_height() * units));
        }
        let (size, origin) = viewport::margin(self.above_panel(ui), CROP_MARGIN);
        (origin, size)
    }

    /// Size of the view above the cropper panel, in view units.
    fn above_panel(&self, ui: &MainWindow) -> (f32, f32) {
        let units = self.units();
        viewport::inset((ui.get_view_width() * units, ui.get_view_height() * units), ui.global::<CropLayout>().get_bottom_inset() * units)
    }

    /// Removes the overlay; a render still in flight is dropped by the id change.
    fn drop_overlay(&self) {
        self.overlay_timer.stop();
        self.latest_id.set(self.latest_id.get() + 1);
        self.requested.set(None);
        self.overlay.set(None);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_view_overlay_source(Image::default());
            ui.set_view_base_visible(true);
        }
    }

    /// Moves the shown overlay with the image; the base is hidden only while the overlay was rendered for exactly this view.
    fn place_overlay(&self, ui: &MainWindow, image: (u32, u32), key: OverlayKey) {
        let Some((part, made_for)) = self.overlay.get() else { return };
        let (x, y, w, h) = viewport::part_rect(key.0, image, key.1, part);
        let (ox, oy) = self.area(ui).0;
        ui.set_view_overlay_x(ox + x);
        ui.set_view_overlay_y(oy + y);
        ui.set_view_overlay_w(w);
        ui.set_view_overlay_h(h);
        ui.set_view_base_visible(made_for != key);
    }

    /// The image size and the key of the current view; None without an image.
    fn overlay_key(&self, ui: &MainWindow) -> Option<((u32, u32), OverlayKey)> {
        let (image, view) = {
            let s = self.state.borrow();
            (s.image, s.view?)
        };
        Some((image, (view, self.area(ui).1, ui.window().scale_factor())))
    }

    /// Debounce timer fired: renders the visible part for the current view unless already asked for it.
    fn request_overlay(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(source) = self.vector.borrow().clone() else { return };
        let Some((image, key)) = self.overlay_key(&ui) else { return };
        if self.requested.get() == Some(key) {
            return;
        }
        if self.overlay.get().is_some_and(|o| o.1 == key) {
            // Back on the view the overlay was made for: drop the render in flight for another view instead of rendering again.
            self.latest_id.set(self.latest_id.get() + 1);
            self.requested.set(Some(key));
            return;
        }
        let Some((part, size, px_per_unit)) = overlay::plan(key.0, image, key.1, key.2) else { return };
        let id = self.latest_id.get() + 1;
        self.latest_id.set(id);
        self.requested.set(Some(key));
        let token = self.token.load(Ordering::SeqCst);
        self.overlay_worker.request(Request { token, id, source, part, size, px_per_unit });
    }

    fn overlay_arrived(&self, token: u64, id: u64, part: Part, buffer: Option<Buffer>) {
        let Some(made_for) = self.requested.get() else { return };
        if !overlay::accept(self.token.load(Ordering::SeqCst), self.latest_id.get(), token, id) {
            return;
        }
        let Some(buffer) = buffer else {
            // Failed render: forgotten, so the request after the next view change retries it.
            self.requested.set(None);
            return;
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let Some((image, key)) = self.overlay_key(&ui) else { return };
        self.overlay.set(Some((part, made_for)));
        ui.set_view_overlay_source(Image::from_rgba8(buffer));
        self.place_overlay(&ui, image, key);
    }

    /// Computes the next view from the current one, clamps it and pushes everything to the UI. No-op without an image.
    fn update(&self, next: impl FnOnce(View, (u32, u32), (f32, f32), f32) -> View) {
        let Some(ui) = self.ui.upgrade() else { return };
        let ((ox, oy), view_size) = self.area(&ui);
        let scale = ui.window().scale_factor();
        let units = self.units();
        let mut s = self.state.borrow_mut();
        if s.levels.is_empty() {
            return;
        }
        let (image, raster, scalable) = (s.image, s.raster, s.scalable);
        let max = viewport::max_zoom(image, view_size, scalable);
        let current = s.view.unwrap_or(View { zoom: 1.0, offset_x: 0.0, offset_y: 0.0 });
        let view = viewport::clamp(next(current, image, view_size, max), image, view_size, max);
        s.view = Some(view);
        let (x, y, w, h) = viewport::image_rect(view, image, view_size);
        let want = viewport::level_for(raster_zoom(view.zoom, image, raster) * scale / units, s.levels.len());
        if want == 0
            && s.levels[0].is_none()
            && raster.0.max(raster.1) <= MAX_TEXTURE
            && let Some(buffer) = self.full.borrow().as_ref().and_then(|full| full()).filter(|b| (b.width(), b.height()) == raster)
        {
            s.levels[0] = Some(Image::from_rgba8(buffer));
        }
        let present: Vec<bool> = s.levels.iter().map(Option::is_some).collect();
        let level = pick_level(&present, want);
        let source = if level != s.shown { level.and_then(|i| s.levels[i].clone()) } else { None };
        if source.is_some() {
            s.shown = level;
        }
        let adjust = !viewport::is_fit(&view, image, view_size);
        s.fitted = !adjust;
        // The Slint source holds its own clone; `update` copies level 0 back when the zoom asks for it again.
        if drop_full(&present, s.shown) {
            s.levels[0] = None;
        }
        drop(s);
        ui.set_view_x(logical_pos(ox + x, scalable, units));
        ui.set_view_y(logical_pos(oy + y, scalable, units));
        ui.set_view_w(w / units);
        ui.set_view_h(h / units);
        ui.set_view_smooth(scalable || view.zoom < 4.0);
        if let Some(source) = source {
            ui.set_view_source(source);
        }
        let app = ui.global::<AppState>();
        app.set_zoom_text(SharedString::from(format!("{}%", (view.zoom * 100.0).round_ties_even())));
        app.set_show_adjust(adjust);
        if self.vector.borrow().is_some() {
            self.place_overlay(&ui, image, (view, view_size, scale));
            self.overlay_timer.start(slint::TimerMode::SingleShot, OVERLAY_DELAY, || {
                if let Some(host) = CURRENT.with(|c| c.borrow().upgrade()) {
                    host.request_overlay();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn run(w: u32, h: u32, bytes: &[u8], stale: &dyn Fn() -> bool) -> Vec<(usize, u32, u32, Vec<u8>)> {
        let sizes = level_sizes(w, h);
        let mut out = Vec::new();
        build_levels(w, h, bytes, &sizes, first_displayable(&sizes), stale, &mut |i, b| {
            out.push((i, b.width(), b.height(), b.as_bytes().to_vec()));
            true
        });
        out
    }

    #[test]
    fn actual_size_is_physical_pixels_for_bitmaps_only() {
        let image = (1000, 501);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let units = view_units(false, scale);
            let view = (1600.0 * units, 900.0 * units);
            let (_, y, w, _) = viewport::image_rect(viewport::centered(1.0, image, view, viewport::MAX_ZOOM), image, view);
            assert!((w / units * scale - 1000.0).abs() < 0.01, "{scale}");
            let physical = logical_pos(y, false, units) * scale;
            assert!((physical - physical.round()).abs() < 0.01, "{scale}: {physical}");
        }
        assert_eq!(view_units(true, 1.5), 1.0);
        assert_eq!(logical_pos(10.4, true, 1.0), 10.4);
    }

    #[test]
    fn raster_zoom_converts_display_units() {
        assert_eq!(raster_zoom(2.0, (16, 16), (1024, 1024)), 2.0 * 16.0 / 1024.0);
        assert_eq!(raster_zoom(0.5, (800, 600), (800, 600)), 0.5);
        assert_eq!(raster_zoom(1.0, (0, 0), (0, 0)), 1.0);
    }

    #[test]
    fn level_sizes_halve_until_1024() {
        assert_eq!(level_sizes(800, 600), vec![(800, 600)]);
        assert_eq!(level_sizes(1024, 10), vec![(1024, 10)]);
        assert_eq!(level_sizes(4000, 3000), vec![(4000, 3000), (2000, 1500), (1000, 750)]);
        assert_eq!(level_sizes(5000, 1), vec![(5000, 1), (2500, 1), (1250, 1), (625, 1)]);
    }

    #[test]
    fn oversized_level_zero_is_skipped() {
        let sizes = level_sizes(20000, 100);
        assert_eq!(first_displayable(&sizes), 1);
        assert_eq!(first_displayable(&level_sizes(16384, 10)), 0);
    }

    #[test]
    fn full_level_goes_once_a_smaller_one_is_shown() {
        assert!(drop_full(&[true, true, true], Some(1)));
        assert!(!drop_full(&[true, true, true], Some(0)));
        assert!(!drop_full(&[true, true, true], None));
        assert!(!drop_full(&[true, true, false], Some(1)));
        assert!(!drop_full(&[true], Some(0)));
    }

    #[test]
    fn pick_level_falls_back() {
        assert_eq!(pick_level(&[true, false, false], 2), Some(0));
        assert_eq!(pick_level(&[true, true, true], 1), Some(1));
        assert_eq!(pick_level(&[false, false, true], 0), Some(2));
        assert_eq!(pick_level(&[false], 0), None);
        assert_eq!(pick_level(&[], 0), None);
    }

    #[test]
    fn pending_fit_waits_for_a_view_with_area() {
        assert_eq!(resolve_pending(true, (0.0, 0.0)), (false, true));
        assert_eq!(resolve_pending(true, (800.0, 0.0)), (false, true));
        assert_eq!(resolve_pending(true, (800.0, 600.0)), (true, false));
        assert_eq!(resolve_pending(false, (800.0, 600.0)), (false, false));
        assert_eq!(resolve_pending(false, (0.0, 0.0)), (false, false));
        assert_eq!(resolve_pending(true, (8.0, 8.0)), (false, true));
        assert_eq!(resolve_pending(true, (32.0, 32.0)), (true, false));
        assert_eq!(resolve_pending(false, (8.0, 8.0)), (false, false));
    }

    #[test]
    fn levels_stop_at_1024_and_match_sizes() {
        let bytes = vec![255u8; 3000 * 2000 * 4];
        let out = run(3000, 2000, &bytes, &|| false);
        assert_eq!(out.iter().map(|l| l.0).collect::<Vec<_>>(), vec![1, 2]);
        let last = out.last().map(|l| (l.1, l.2)).unwrap_or_default();
        assert!(last.0.max(last.1) <= LEVEL_STOP, "{last:?}");
        assert!(out.iter().all(|l| l.3.len() == (l.1 * l.2 * 4) as usize));
    }

    #[test]
    fn stale_token_stops_the_build() {
        let bytes = vec![255u8; 3000 * 2000 * 4];
        assert!(run(3000, 2000, &bytes, &|| true).is_empty());
        // Fresh for the first check of level 1 and for its emit check, stale afterwards: only level 1 comes out.
        let calls = Cell::new(0);
        let out = run(3000, 2000, &bytes, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 2
        });
        assert_eq!(out.iter().map(|l| l.0).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn transparent_edges_do_not_darken() {
        // Opaque white up to column 1022, transparent black from 1023: the half-covered block must stay white.
        let (w, h) = (2048u32, 4u32);
        let mut bytes = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                bytes.extend_from_slice(if x < 1023 { &[255, 255, 255, 255] } else { &[0, 0, 0, 0] });
            }
        }
        let out = run(w, h, &bytes, &|| false);
        let level = &out[0];
        let px = &level.3[511 * 4..511 * 4 + 4];
        assert!(px[3] > 0 && px[3] < 255, "{px:?}");
        assert!(px[0] >= 250, "{px:?}");
    }
}
