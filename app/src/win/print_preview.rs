//! Printing through the modern print UI (Windows 11), which shows a preview: the WinRT print manager raises a print task whose
//! source draws the page with Direct2D, into DXGI surfaces for the preview and into an `ID2D1PrintControl` for the job.
//! Same page as `print::print`, the `PrintDlgExW` path kept as the fallback.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use image::RgbaImage;
use windows::Foundation::{Rect, TypedEventHandler};
use windows::Graphics::Printing::{IPrintDocumentSource, IPrintDocumentSource_Impl, PrintManager, PrintPageDescription, PrintTaskCompletedEventArgs, PrintTaskCompletion, PrintTaskOptions, PrintTaskRequestedEventArgs, PrintTaskSourceRequestedHandler};
use windows::Win32::Foundation::{E_UNEXPECTED, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_INTERPOLATION_MODE_LINEAR, D2D1CreateFactory, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1Image,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::Graphics::Printing::{FinalPageCount, IPrintPreviewDxgiPackageTarget};
use windows::Win32::Storage::Xps::Printing::IPrintDocumentPackageTarget;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::WinRT::Printing::{IPrintDocumentPageSource, IPrintDocumentPageSource_Impl, IPrintManagerInterop, IPrintPreviewPageCollection, IPrintPreviewPageCollection_Impl};
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage};
use windows::core::{Error, HSTRING, IInspectable, IUnknownImpl, Interface, Ref, Result, implement};

use super::print::{PAGE_MARGIN_DIP, bgra_reduced, composite_on_white, layout_dip};

/// How the print UI ended.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Printed,
    Cancelled,
    Failed(String),
}

type Done = Arc<Mutex<Option<Box<dyn FnOnce(Outcome) + Send>>>>;
type Token = Arc<Mutex<Option<i64>>>;

/// Jobs being produced or spooled in this process: the app waits for them before exiting.
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    // The PrintTaskRequested registration of the last print: its handler removes it on any thread, the next print removes a stale one.
    static REQUESTED: RefCell<Option<Token>> = const { RefCell::new(None) };
    static QUEUE_READY: Cell<bool> = const { Cell::new(false) };
}

/// Opens the modern print UI for `hwnd` and returns at once. Err when the modern pipeline cannot start: the caller falls back.
/// On Ok, `done` runs exactly once, on any thread, when the print UI closes or the job ends.
pub fn start(hwnd: HWND, pixels: RgbaImage, job_name: &str, done: impl FnOnce(Outcome) + Send + 'static) -> std::result::Result<(), String> {
    ensure_dispatcher_queue();
    let done: Done = Arc::new(Mutex::new(Some(Box::new(done))));
    let started = show(hwnd, pixels, HSTRING::from(job_name), &done);
    match started {
        Ok(()) => Ok(()),
        // The task handler may have run, and reported, before the failure: `done` was then consumed and owns the outcome.
        Err(_) if lock(&done).take().is_none() => Ok(()),
        Err(e) => Err(e.message()),
    }
}

/// The print manager event and the async call that shows the UI, on the UI thread.
fn show(hwnd: HWND, pixels: RgbaImage, title: HSTRING, done: &Done) -> Result<()> {
    // SAFETY: plain query on the app's live window.
    let dpi = match unsafe { GetDpiForWindow(hwnd) } {
        0 => 96.0,
        dpi => dpi as f32,
    };
    let interop = windows::core::factory::<PrintManager, IPrintManagerInterop>()?;
    // SAFETY: `hwnd` is the app's live top-level window, on this thread.
    let manager: PrintManager = unsafe { interop.GetForWindow(hwnd) }?;
    if let Some(stale) = REQUESTED.take() {
        unregister(&manager, &stale);
    }
    let token: Token = Arc::default();
    // Taken on the first call: a handler left registered holds no picture.
    let pixels = Mutex::new(Some(Arc::new(Mutex::new(Pixels { image: pixels, flat: false }))));
    let task_done = done.clone();
    let handler_token = token.clone();
    let handler = TypedEventHandler::<PrintManager, PrintTaskRequestedEventArgs>::new(move |sender, args| {
        // One task per print: a later print UI must not raise this handler next to its own.
        if let Ok(manager) = sender.ok() {
            unregister(manager, &handler_token);
        }
        let pixels = lock(&pixels).take().ok_or_else(|| Error::from(E_UNEXPECTED))?;
        let created = create_task(args.ok()?, &title, pixels, dpi, &task_done);
        if let Err(e) = &created {
            finish(&task_done, Outcome::Failed(format!("cannot create the print task: {}", e.message())));
        }
        created
    });
    *lock(&token) = Some(manager.PrintTaskRequested(&handler)?);
    REQUESTED.set(Some(token.clone()));
    // windows-future is not a direct dependency: its async type is named through `ShowPrintUIAsync`, which returns the same one.
    // SAFETY: as above.
    let shown = same_type(PrintManager::ShowPrintUIAsync, unsafe { interop.ShowPrintUIForWindowAsync(hwnd) });
    let shown = match shown {
        Ok(op) => op,
        Err(e) => {
            unregister(&manager, &token);
            return Err(e);
        }
    };
    let ui_done = done.clone();
    // True once the UI is up: the task's Completed event then reports the end. False or an error: no task will.
    let watched = shown.when(move |result| match result {
        Ok(true) => {}
        // Not shown for a benign reason (already open, refused): no error dialog, as for a cancel.
        Ok(false) => {
            eprintln!("the print UI was not shown");
            finish(&ui_done, Outcome::Cancelled);
        }
        Err(e) => finish(&ui_done, Outcome::Failed(format!("the print UI failed: {}", e.message()))),
    });
    // The UI is on its way: a fallback dialog now would open on top of it.
    if let Err(e) = watched {
        eprintln!("cannot watch the print UI: {}", e.message());
    }
    Ok(())
}

fn unregister(manager: &PrintManager, token: &Token) {
    let taken = lock(token).take();
    if let Some(token) = taken {
        let _ = manager.RemovePrintTaskRequested(token);
    }
}

/// After the event loop: lets jobs still being produced or spooled finish, up to `limit`. Returns at once when none is.
pub fn wait_for_jobs(limit: Duration) {
    let end = Instant::now() + limit;
    while IN_FLIGHT.load(Ordering::SeqCst) > 0 && Instant::now() < end {
        // SAFETY: plain message pump on this thread; the print system may report through its queue.
        unsafe {
            MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// Counts a job in flight once, from its first `MakeDocument` until it ends.
fn job_started(job: &AtomicBool) {
    if !job.swap(true, Ordering::SeqCst) {
        IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    }
}

fn job_ended(job: &AtomicBool) {
    if job.swap(false, Ordering::SeqCst) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

fn same_type<T>(_: fn() -> Result<T>, value: Result<T>) -> Result<T> {
    value
}

/// The print task, its source and its completion.
fn create_task(args: &PrintTaskRequestedEventArgs, title: &HSTRING, pixels: Arc<Mutex<Pixels>>, dpi: f32, done: &Done) -> Result<()> {
    let job = Arc::new(AtomicBool::new(false));
    let source_job = job.clone();
    let source_requested = PrintTaskSourceRequestedHandler::new(move |args| {
        let source: IPrintDocumentSource = Source {
            pixels: pixels.clone(),
            dpi,
            job: source_job.clone(),
            state: Mutex::new(State::default()),
        }
        .into();
        args.ok()?.SetSource(&source)
    });
    let task = args.Request()?.CreatePrintTask(title, &source_requested)?;
    let done = done.clone();
    task.Completed(&TypedEventHandler::<_, PrintTaskCompletedEventArgs>::new(move |_, args| {
        job_ended(&job);
        let result = args.ok().and_then(|a| a.Completion());
        finish(&done, result.map_or_else(|e| Outcome::Failed(e.message()), outcome));
        Ok(())
    }))?;
    Ok(())
}

/// The print manager needs a DispatcherQueue on the window's thread to raise its events; winit does not create one.
fn ensure_dispatcher_queue() {
    if QUEUE_READY.replace(true) {
        return;
    }
    let options = DispatcherQueueOptions {
        dwSize: size_of::<DispatcherQueueOptions>() as u32,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_STA,
    };
    // SAFETY: plain struct argument; the queue belongs to the calling (UI) thread.
    match unsafe { CreateDispatcherQueueController(options) } {
        // Kept for the process: the queue lives as long as its controller.
        Ok(controller) => std::mem::forget(controller),
        Err(e) => eprintln!("cannot create a dispatcher queue: {e}"),
    }
}

fn finish(done: &Done, outcome: Outcome) {
    let f = lock(done).take();
    if let Some(f) = f {
        f(outcome);
    }
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the app reports for a finished print task.
fn outcome(completion: PrintTaskCompletion) -> Outcome {
    match completion {
        PrintTaskCompletion::Submitted => Outcome::Printed,
        PrintTaskCompletion::Failed => Outcome::Failed("the print task failed".into()),
        _ => Outcome::Cancelled,
    }
}

/// The picture, composited on white on first use (off the UI thread), then reduced per target.
struct Pixels {
    image: RgbaImage,
    flat: bool,
}

impl Pixels {
    fn flat(&mut self) -> &RgbaImage {
        if !self.flat {
            composite_on_white(&mut self.image);
            self.flat = true;
        }
        &self.image
    }
}

#[derive(Default)]
struct State {
    ctx: Option<ID2D1DeviceContext>,
    preview: Option<IPrintPreviewDxgiPackageTarget>,
    page: Option<PrintPageDescription>,
}

impl State {
    /// The Direct2D context on a WARP device, created for this print only.
    fn ctx(&mut self) -> Result<ID2D1DeviceContext> {
        if let Some(ctx) = &self.ctx {
            return Ok(ctx.clone());
        }
        let mut d3d = None;
        // SAFETY: out pointers to locals; WARP needs no adapter.
        let ctx = unsafe {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            let dxgi: IDXGIDevice = d3d.ok_or_else(|| Error::from(E_UNEXPECTED))?.cast()?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?
        };
        self.ctx = Some(ctx.clone());
        Ok(ctx)
    }
}

/// The document source handed to the print task: the print system calls it on its own threads, hence the mutexes.
#[implement(IPrintDocumentPageSource, IPrintPreviewPageCollection, IPrintDocumentSource)]
struct Source {
    pixels: Arc<Mutex<Pixels>>,
    /// Display DPI of the owner window, for crisp preview surfaces.
    dpi: f32,
    /// In flight from the first `MakeDocument` until the task completes (or the document fails).
    job: Arc<AtomicBool>,
    state: Mutex<State>,
}

impl IPrintDocumentSource_Impl for Source_Impl {}

impl IPrintDocumentPageSource_Impl for Source_Impl {
    fn GetPreviewPageCollection(&self, target: Ref<IPrintDocumentPackageTarget>) -> Result<IPrintPreviewPageCollection> {
        let target = target.ok()?;
        // SAFETY: the target is valid for the call; the DXGI preview target's id is its interface id.
        let preview: IPrintPreviewDxgiPackageTarget = unsafe { target.GetPackageTarget(&IPrintPreviewDxgiPackageTarget::IID) }?;
        lock(&self.state).preview = Some(preview);
        Ok(self.to_object().into_interface())
    }

    fn MakeDocument(&self, options: Ref<IInspectable>, target: Ref<IPrintDocumentPackageTarget>) -> Result<()> {
        job_started(&self.job);
        let made = self.make_document(options, target);
        if let Err(e) = &made {
            // No page goes out: nothing to wait for at exit.
            job_ended(&self.job);
            eprintln!("cannot print the image: {}", e.message());
        }
        made
    }
}

impl Source_Impl {
    fn make_document(&self, options: Ref<IInspectable>, target: Ref<IPrintDocumentPackageTarget>) -> Result<()> {
        let page = options.ok()?.cast::<PrintTaskOptions>()?.GetPageDescription(1)?;
        let mut state = lock(&self.state);
        let made = self.print(&mut state, &page, target.ok()?);
        // The job is out: the device is not needed any more.
        state.ctx = None;
        made
    }
}

impl IPrintPreviewPageCollection_Impl for Source_Impl {
    fn Paginate(&self, _current: u32, options: Ref<IInspectable>) -> Result<()> {
        // Called again when the paper or the orientation changes: the preview is laid out anew.
        let page = options.ok()?.cast::<PrintTaskOptions>()?.GetPageDescription(1)?;
        let preview = {
            let mut state = lock(&self.state);
            state.page = Some(page);
            state.preview.clone()
        };
        // Outside the lock: the print system may call back into MakePage from these.
        let Some(preview) = preview else { return Ok(()) };
        // SAFETY: the preview target stays valid while the print UI holds this source.
        unsafe {
            preview.SetJobPageCount(FinalPageCount, 1)?;
            preview.InvalidatePreview()
        }
    }

    fn MakePage(&self, _page: u32, width: f32, height: f32) -> Result<()> {
        let Some((preview, surface)) = self.draw_preview(width, height)? else { return Ok(()) };
        // SAFETY: the surface is ours and no longer drawn to; outside the lock, the print system may call back from here.
        unsafe { preview.DrawPage(1, &surface, self.dpi, self.dpi) }
    }
}

impl Source_Impl {
    /// The preview page drawn into a new surface, under the state lock.
    fn draw_preview(&self, width: f32, height: f32) -> Result<Option<(IPrintPreviewDxgiPackageTarget, IDXGISurface)>> {
        let mut state = lock(&self.state);
        let (Some(page), Some(preview)) = (state.page, state.preview.clone()) else { return Ok(None) };
        let ctx = state.ctx()?;
        // SAFETY: the context and the target bitmap are used under the state lock, by this thread only.
        unsafe {
            let page_dip = (page.PageSize.Width, page.PageSize.Height);
            let Some((size, dpi)) = preview_target(page_dip, (width, height), self.dpi, ctx.GetMaximumBitmapSize()) else { return Ok(None) };
            let target = ctx.CreateBitmap(D2D_SIZE_U { width: size.0, height: size.1 }, None, 0, &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, (self.dpi, self.dpi)))?;
            ctx.SetTarget(&target);
            ctx.SetDpi(dpi.0, dpi.1);
            let drawn = draw_page(&ctx, &mut lock(&self.pixels), &page, dpi);
            ctx.SetTarget(None::<&ID2D1Image>);
            drawn?;
            Ok(Some((preview, target.GetSurface()?)))
        }
    }

    /// The job: one page recorded in a command list, at the printer resolution, sent through a Direct2D print control.
    fn print(&self, state: &mut State, page: &PrintPageDescription, target: &IPrintDocumentPackageTarget) -> Result<()> {
        let ctx = state.ctx()?;
        // SAFETY: the context, the command list and the print control are used under the state lock, by this thread only.
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let control = ctx.GetDevice()?.CreatePrintControl(&wic, target, None)?;
            let list = ctx.CreateCommandList()?;
            ctx.SetTarget(&list);
            ctx.SetDpi(96.0, 96.0);
            let drawn = draw_page(&ctx, &mut lock(&self.pixels), page, (printer_dpi(page.DpiX), printer_dpi(page.DpiY)));
            ctx.SetTarget(None::<&ID2D1Image>);
            drawn?;
            list.Close()?;
            control.AddPage(
                &list,
                D2D_SIZE_F {
                    width: page.PageSize.Width,
                    height: page.PageSize.Height,
                },
                None,
                None,
                None,
            )?;
            control.Close()
        }
    }
}

/// A driver reporting no resolution still gets a sharp page.
fn printer_dpi(dpi: u32) -> f32 {
    if dpi == 0 { 600.0 } else { dpi as f32 }
}

fn bitmap_props(options: D2D1_BITMAP_OPTIONS, dpi: (f32, f32)) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi.0,
        dpiY: dpi.1,
        bitmapOptions: options,
        ..Default::default()
    }
}

/// White page, then the picture fitted in the imageable area minus the margin, uploaded at no more pixels than `dpi` places there.
/// SAFETY: `ctx` has a target set and is used by this thread only.
unsafe fn draw_page(ctx: &ID2D1DeviceContext, pixels: &mut Pixels, page: &PrintPageDescription, dpi: (f32, f32)) -> Result<()> {
    let image = pixels.flat();
    let Rect { X, Y, Width, Height } = page.ImageableRect;
    let (x, y, w, h) = layout_dip(image.dimensions(), (X, Y, Width, Height), PAGE_MARGIN_DIP);
    unsafe {
        let size = upload_size(image.dimensions(), (w, h), dpi, ctx.GetMaximumBitmapSize());
        let bgra = bgra_reduced(image, size);
        let bitmap = ctx.CreateBitmap(D2D_SIZE_U { width: size.0, height: size.1 }, Some(bgra.as_ptr().cast()), size.0 * 4, &bitmap_props(D2D1_BITMAP_OPTIONS::default(), (96.0, 96.0)))?;
        ctx.BeginDraw();
        ctx.Clear(Some(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }));
        ctx.DrawBitmap(&bitmap, Some(&D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        ctx.EndDraw(None, None)
    }
}

/// Preview surface for a preview page of `asked` DIPs shown at the display `dpi` (Microsoft's D2D print preview sample): its pixel
/// size, capped by the device, and the context DPI that scales the page (DIPs) onto it. None when the print UI asks nonsense.
fn preview_target(page: (f32, f32), asked: (f32, f32), dpi: f32, max: u32) -> Option<((u32, u32), (f32, f32))> {
    let valid = |v: f32| v.is_finite() && v > 0.0;
    if !(valid(page.0) && valid(page.1) && valid(asked.0) && valid(asked.1) && valid(dpi)) {
        return None;
    }
    let px = |dip: f32| ((dip * dpi / 96.0).ceil().min(max.max(1) as f32) as u32).max(1);
    let size = (px(asked.0), px(asked.1));
    // Context DPI from the final pixel size, so the page fills the surface even when the cap applied.
    Some((size, (96.0 * size.0 as f32 / page.0, 96.0 * size.1 as f32 / page.1)))
}

/// Pixels to upload for an image drawn on `rect` (DIPs) at `dpi`: no more than the image has nor than the target places, within `max`.
fn upload_size(image: (u32, u32), rect: (f32, f32), dpi: (f32, f32), max: u32) -> (u32, u32) {
    let fit = |dip: f32, dpi: f32, have: u32| ((dip * dpi / 96.0).ceil() as u32).clamp(1, have.max(1));
    let (w, h) = (fit(rect.0, dpi.0, image.0), fit(rect.1, dpi.1, image.1));
    let (big, max) = (w.max(h), max.max(1));
    if big <= max {
        return (w, h);
    }
    let shrink = |v: u32| ((u64::from(v) * u64::from(max) / u64::from(big)) as u32).max(1);
    (shrink(w), shrink(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_surface_maps_the_page() {
        // A4 portrait (793.7 x 1122.5 DIPs) shown as a 400 x 565.7 DIP preview at 144 DPI: 600 x 849 pixels.
        let ((w, h), (dx, dy)) = preview_target((793.7, 1122.5), (400.0, 565.7), 144.0, 16384).unwrap();
        assert_eq!((w, h), (600, 849));
        // The context DPI maps the whole page onto the surface: 793.7 DIPs * dx / 96 = 600 px.
        assert!((793.7 * dx / 96.0 - 600.0).abs() < 0.01 && (1122.5 * dy / 96.0 - 849.0).abs() < 0.01);
        // Never larger than the device allows.
        assert_eq!(preview_target((793.7, 1122.5), (40000.0, 1.0), 96.0, 16384).unwrap().0, (16384, 1));
        // NaN, zero, negative or infinite sizes are refused.
        for bad in [f32::NAN, 0.0, -5.0, f32::INFINITY] {
            assert!(preview_target((793.7, 1122.5), (bad, 400.0), 96.0, 16384).is_none());
            assert!(preview_target((bad, 1122.5), (400.0, 400.0), 96.0, 16384).is_none());
        }
    }

    #[test]
    fn upload_is_reduced_to_the_target() {
        // A 10000 px square on a 600 DIP square at 96 DPI: 600 pixels; at 600 DPI: 3750.
        assert_eq!(upload_size((10000, 10000), (600.0, 600.0), (96.0, 96.0), 16384), (600, 600));
        assert_eq!(upload_size((10000, 10000), (600.0, 600.0), (600.0, 600.0), 16384), (3750, 3750));
        // A 16 px icon enlarged on the page is uploaded as is.
        assert_eq!(upload_size((16, 16), (600.0, 600.0), (600.0, 600.0), 16384), (16, 16));
        // A 2400 DPI printer would need more than the device limit: scaled down, aspect kept.
        assert_eq!(upload_size((40000, 20000), (800.0, 400.0), (2400.0, 2400.0), 16384), (16384, 8192));
    }

    #[test]
    fn completion_outcomes() {
        assert_eq!(outcome(PrintTaskCompletion::Submitted), Outcome::Printed);
        assert_eq!(outcome(PrintTaskCompletion::Canceled), Outcome::Cancelled);
        assert_eq!(outcome(PrintTaskCompletion::Abandoned), Outcome::Cancelled);
        assert!(matches!(outcome(PrintTaskCompletion::Failed), Outcome::Failed(_)));
    }
}
