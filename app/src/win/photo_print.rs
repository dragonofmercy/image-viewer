//! The Windows photo printing wizard (the Explorer's Print verb on a picture): paper sizes, layouts, copies and preview, all drawn by the system.
//! It prints files, so a modified or pasted picture goes through a PNG in a per-process temporary folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use image::RgbaImage;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use viewer_core::files::{extension_of, normalize_extension};
use windows::Win32::Foundation::{HWND, LPARAM, POINTL};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject};
use windows::Win32::System::Ole::{DROPEFFECT_COPY, IDropTarget};
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::{BOOL, GUID, HSTRING, Result};

/// `CLSID_PrintPhotosDropTarget`: dropping files on it opens the wizard, as the shell does for the Print verb.
const CLSID_PRINT_PHOTOS: GUID = GUID::from_u128(0x60fd46de_f830_4894_a628_6fa81bc0190d);

/// Set once the wizard was opened: only then does the exit wait for its window.
static OPENED: AtomicBool = AtomicBool::new(false);

/// Formats the wizard reads through WIC on every Windows install (normalized extensions); anything else is printed from a PNG copy.
const WIZARD_FORMATS: [&str; 5] = [".jpg", ".png", ".bmp", ".gif", ".tiff"];

/// True when the file on disk can be handed to the wizard as is.
pub fn prints_as_is(path: &Path) -> bool {
    extension_of(path).is_some_and(|e| WIZARD_FORMATS.contains(&normalize_extension(&e).as_str()))
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("ImageViewer-print-{}", std::process::id()))
}

/// Writes `pixels` as a PNG for the wizard. The file must outlive the wizard, so it is only removed by `cleanup` at exit.
pub fn write_temp(pixels: &RgbaImage, name: &str) -> std::result::Result<PathBuf, String> {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // shortcut: a crash leaves the folder behind, sweep old ImageViewer-print-* folders at startup if that ever matters.
    let stem = Path::new(name).file_stem().map_or("image".into(), |s| s.to_string_lossy().into_owned());
    let file = (0..).map(|i| dir.join(if i == 0 { format!("{stem}.png") } else { format!("{stem} ({i}).png") })).find(|p| !p.exists()).expect("unbounded range");
    // Fast compression: the copy only feeds the wizard and is deleted at exit, and it is written on the UI thread.
    let out = std::io::BufWriter::new(std::fs::File::create(&file).map_err(|e| e.to_string())?);
    pixels.write_with_encoder(PngEncoder::new_with_quality(out, CompressionType::Fast, FilterType::Adaptive)).map_err(|e| e.to_string())?;
    Ok(file)
}

/// Opens the wizard on `file`. It is modeless and lives in this process: see `wait_for_wizard`.
pub fn show(file: &Path) -> Result<()> {
    // SAFETY: plain COM calls on the UI thread (STA, initialised by winit); every interface is owned and released by its wrapper.
    unsafe {
        let target: IDropTarget = CoCreateInstance(&CLSID_PRINT_PHOTOS, None, CLSCTX_INPROC_SERVER)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        let mut effect = DROPEFFECT_COPY;
        target.DragEnter(&data, MK_LBUTTON, POINTL::default(), &mut effect)?;
        target.Drop(&data, MK_LBUTTON, POINTL::default(), &mut effect)?;
    }
    OPENED.store(true, Ordering::SeqCst);
    Ok(())
}

/// After the event loop (main window hidden): keeps the process, and so an open wizard, alive until no dialog of this process is visible, then removes the temporary copies.
pub fn wait_for_wizard() {
    while OPENED.load(Ordering::SeqCst) && has_visible_dialog() {
        // In case the wizard runs on this thread.
        super::print::pump_messages(200);
    }
    let _ = std::fs::remove_dir_all(temp_dir());
}

/// `#32770`, the class of dialogs and property sheets.
const DIALOG_CLASS: [u16; 6] = [b'#' as u16, b'3' as u16, b'2' as u16, b'7' as u16, b'7' as u16, b'0' as u16];

/// A visible `#32770` window (dialog or property sheet, the wizard's class) owned by this process.
fn has_visible_dialog() -> bool {
    unsafe extern "system" fn visit(hwnd: HWND, found: LPARAM) -> BOOL {
        let mut pid = 0;
        // SAFETY: `hwnd` comes from EnumWindows and `found` points to the bool owned by the caller below.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != GetCurrentProcessId() || !IsWindowVisible(hwnd).as_bool() {
                return true.into();
            }
            let mut class = [0u16; 8];
            let len = GetClassNameW(hwnd, &mut class).max(0) as usize;
            if class[..len] == DIALOG_CLASS {
                *(found.0 as *mut bool) = true;
                return false.into();
            }
        }
        true.into()
    }
    let mut found = false;
    // SAFETY: the callback only writes `found`, which outlives the call; an early stop makes EnumWindows return an error, ignored.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut found as *mut bool as isize)) };
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wizard_formats() {
        assert!(prints_as_is(Path::new(r"C:\a\photo.JPG")));
        assert!(prints_as_is(Path::new("b.tiff")));
        assert!(!prints_as_is(Path::new("c.heic")));
        assert!(!prints_as_is(Path::new("d.svg")));
        assert!(!prints_as_is(Path::new("noext")));
    }
}
