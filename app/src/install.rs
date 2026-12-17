//! Velopack install integration: startup hooks, the update protocol, the toast identity and the 1.x toast activator.
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use viewer_core::association::{AssociationService, FileAssociationPlan};
use viewer_core::files::SUPPORTED_FILE_TYPES;
use viewer_core::settings::Settings;
use winreg::RegKey;
use winreg::enums::*;

use crate::launch::PROTOCOL;

pub const REPOSITORY_URL: &str = "https://github.com/dragonofmercy/image-viewer";
pub const AUMID: &str = "velopack.Dragon.ImageViewer";

/// `root` is "" in production; tests pass a sandbox prefix prepended to every key path.
pub struct Integration {
    root: String,
}

/// A missing key, value or folder is `None`: removing or reading something that is already gone is not an error.
fn optional<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

fn ignore_missing(r: io::Result<()>) -> io::Result<()> {
    optional(r).map(drop)
}

fn exe() -> Option<PathBuf> {
    std::env::current_exe().map_err(|e| eprintln!("cannot locate the executable: {e}")).ok()
}

/// `{` + 36 hex digits and dashes + `}`, so the value can never walk out of the CLSID key.
fn is_guid(s: &str) -> bool {
    s.len() == 38 && s.starts_with('{') && s.ends_with('}') && s[1..37].chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

impl Integration {
    pub fn new(root: &str) -> Self {
        Self { root: root.to_string() }
    }

    fn classes(&self, sub: &str) -> String {
        if self.root.is_empty() { format!(r"Software\Classes\{sub}") } else { format!(r"{}\Software\Classes\{sub}", self.root) }
    }

    fn hkcu() -> RegKey {
        RegKey::predef(HKEY_CURRENT_USER)
    }

    fn aumid_key(&self) -> String {
        self.classes(&format!(r"AppUserModelId\{AUMID}"))
    }

    pub fn register(&self, exe: &Path) -> io::Result<()> {
        let exe = exe.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "executable path is not valid Unicode"))?;
        let (key, _) = Self::hkcu().create_subkey(self.classes(PROTOCOL))?;
        key.set_value("", &"URL:Image Viewer")?;
        key.set_value("URL Protocol", &"")?;
        let (cmd, _) = Self::hkcu().create_subkey(self.classes(&format!(r"{PROTOCOL}\shell\open\command")))?;
        cmd.set_value("", &format!("\"{exe}\" \"%1\""))?;
        let (id, _) = Self::hkcu().create_subkey(self.aumid_key())?;
        id.set_value("DisplayName", &"Image Viewer")?;
        id.set_value("IconUri", &exe)?;
        Ok(())
    }

    pub fn unregister(&self) -> io::Result<()> {
        let protocol = ignore_missing(Self::hkcu().delete_subkey_all(self.classes(PROTOCOL)));
        let identity = ignore_missing(Self::hkcu().delete_subkey_all(self.aumid_key()));
        protocol.and(identity)
    }

    /// 1.x registered a Windows App SDK toast activator under the same AUMID: drop its CLSID and the pointer to it.
    pub fn remove_legacy_activator(&self) -> io::Result<()> {
        let Some(id) = optional(Self::hkcu().open_subkey_with_flags(self.aumid_key(), KEY_READ | KEY_SET_VALUE))? else { return Ok(()) };
        let Some(guid) = optional(id.get_value::<String, _>("CustomActivator"))? else { return Ok(()) };
        if !is_guid(&guid) {
            return Ok(());
        }
        let tree = ignore_missing(Self::hkcu().delete_subkey_all(self.classes(&format!(r"CLSID\{guid}"))));
        let value = ignore_missing(id.delete_value("CustomActivator"));
        tree.and(value)
    }
}

fn log(step: &str, r: io::Result<()>) {
    if let Err(e) = r {
        eprintln!("{step} failed: {e}");
    }
}

/// The 1.x launcher stub `ImageViewer.exe` beside `current\`, which Velopack leaves behind now that the stub is named after the pack
/// title (`Image Viewer.exe`). `None` unless `exe` runs from the install's `current` folder, so nothing outside the install is touched.
fn legacy_stub(exe: &Path) -> Option<PathBuf> {
    let current = exe.parent()?;
    let root = current.parent().filter(|_| current.file_name().is_some_and(|n| n.eq_ignore_ascii_case("current")))?;
    Some(root.join("ImageViewer.exe"))
}

fn integrate() {
    if let Some(exe) = exe() {
        log("register integration", Integration::new("").register(&exe));
        if let Some(stub) = legacy_stub(&exe) {
            log("remove legacy launcher", ignore_missing(std::fs::remove_file(stub)));
        }
    }
    log("remove legacy activator", Integration::new("").remove_legacy_activator());
}

fn uninstall() {
    if let Some(exe) = exe() {
        let plan = FileAssociationPlan::new(&exe.to_string_lossy(), &SUPPORTED_FILE_TYPES);
        log("unregister file associations", AssociationService::new("", Settings::app()).unregister(&plan));
    }
    log("unregister integration", Integration::new("").unregister());
}

/// Update manager of this install, `None` for a debug run or a loose copy.
/// Only the Velopack manager reads `IMAGEVIEWER_UPDATE_FEED` here (a folder instead of GitHub); the in-app update check reads the folder in `updates.rs`.
pub fn installed() -> Option<velopack::UpdateManager> {
    use velopack::sources::{FileSource, GithubSource};
    match std::env::var_os("IMAGEVIEWER_UPDATE_FEED").filter(|v| !v.is_empty()) {
        Some(dir) => velopack::UpdateManager::new(FileSource::new(dir), None, None),
        None => velopack::UpdateManager::new(GithubSource::new(REPOSITORY_URL, None, false), None, None),
    }
    .ok()
}

pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ImageViewer";

/// The exe sits in the folder the NSIS setup recorded as InstallLocation (case and one trailing backslash ignored).
fn nsis_location_matches(location: Option<&str>, exe: &Path) -> bool {
    let Some(location) = location.map(|l| l.strip_suffix('\\').unwrap_or(l)).filter(|l| !l.is_empty()) else { return false };
    exe.parent().and_then(Path::to_str).is_some_and(|dir| dir.eq_ignore_ascii_case(location))
}

/// A non-portable Velopack install or an NSIS install: the copies that own the associations and can update themselves.
pub fn is_installed() -> bool {
    if installed().is_some_and(|u| !u.get_is_portable()) {
        return true;
    }
    let location = optional(RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY).and_then(|k| k.get_value::<String, _>("InstallLocation"))).ok().flatten();
    exe().is_some_and(|exe| nsis_location_matches(location.as_deref(), &exe))
}

/// Only a real release install owns the associations: not a debug build, a loose copy or the portable zip.
fn should_register(debug: bool, installed: bool) -> bool {
    !debug && installed
}

#[derive(Debug, PartialEq)]
enum SetupAction {
    Register,
    Unregister,
}

/// `args` excludes argv[0]. The NSIS setup calls these switches after copying files and before removing them.
fn setup_action(args: &[OsString]) -> Option<SetupAction> {
    match args.first()?.to_str()? {
        "--register" => Some(SetupAction::Register),
        "--unregister" => Some(SetupAction::Unregister),
        _ => None,
    }
}

/// Handles `--register` / `--unregister` and returns true: the caller exits without opening a window.
pub fn run_setup_action() -> bool {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match setup_action(&args) {
        Some(SetupAction::Register) => integrate(),
        Some(SetupAction::Unregister) => uninstall(),
        None => return false,
    }
    true
}

/// Re-registers the file associations when the stamp or the exe path changed (cheap no-op otherwise).
pub fn ensure_associations() {
    if !should_register(cfg!(debug_assertions), is_installed()) {
        return;
    }
    let Some(exe) = exe() else { return };
    // A lossy path must never reach the registry.
    let Some(exe) = exe.to_str().filter(|e| !e.is_empty()) else {
        return eprintln!("the executable path is not valid Unicode: file associations not written");
    };
    let plan = FileAssociationPlan::new(exe, &SUPPORTED_FILE_TYPES);
    log("register file associations", AssociationService::new("", Settings::app()).ensure_registered(&plan).map(drop));
}

/// `VelopackApp::build()` panics in `env::args()` on a non-Unicode argument, and the hook launches are ASCII.
fn velopack_safe(args: &[std::ffi::OsString]) -> bool {
    args.iter().all(|a| a.to_str().is_some())
}

/// First statement of `main`. Velopack does nothing when the exe is not an installed copy.
pub fn run_hooks() {
    // Includes argv[0]: `build()` converts the exe path too.
    let args: Vec<_> = std::env::args_os().collect();
    if !velopack_safe(&args) {
        return;
    }
    velopack::VelopackApp::build()
        // Keeps a downloaded package waiting for the Install click instead of applying it at the next start (updates.rs applies it).
        .set_auto_apply_on_startup(false)
        .on_after_install_fast_callback(|_| integrate())
        .on_after_update_fast_callback(|_| integrate())
        .on_before_uninstall_fast_callback(|_| uninstall())
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "{11111111-2222-3333-4444-555555555555}";

    fn sandbox(name: &str) -> String {
        let root = format!(r"SOFTWARE\Dragon Industries\Image Viewer Tests\install-{name}");
        let _ = Integration::hkcu().delete_subkey_all(&root);
        root
    }

    fn read(root: &str, sub: &str, name: &str) -> Option<String> {
        Integration::hkcu().open_subkey(format!(r"{root}\Software\Classes\{sub}")).ok()?.get_value::<String, _>(name).ok()
    }

    fn exists(root: &str, sub: &str) -> bool {
        Integration::hkcu().open_subkey(format!(r"{root}\Software\Classes\{sub}")).is_ok()
    }

    #[test]
    fn register_writes_protocol_and_identity() {
        let root = sandbox("register");
        Integration::new(&root).register(Path::new(r"C:\Apps\ImageViewer.exe")).unwrap();
        assert_eq!(read(&root, PROTOCOL, "").as_deref(), Some("URL:Image Viewer"));
        assert_eq!(read(&root, PROTOCOL, "URL Protocol").as_deref(), Some(""));
        assert_eq!(read(&root, r"dragon-imageviewer\shell\open\command", "").as_deref(), Some(r#""C:\Apps\ImageViewer.exe" "%1""#));
        let id = format!(r"AppUserModelId\{AUMID}");
        assert_eq!(read(&root, &id, "DisplayName").as_deref(), Some("Image Viewer"));
        assert_eq!(read(&root, &id, "IconUri").as_deref(), Some(r"C:\Apps\ImageViewer.exe"));
        let _ = Integration::hkcu().delete_subkey_all(&root);
    }

    #[test]
    fn legacy_activator_is_removed() {
        let root = sandbox("legacy");
        let it = Integration::new(&root);
        it.remove_legacy_activator().unwrap(); // missing keys are not an error
        it.register(Path::new(r"C:\Apps\ImageViewer.exe")).unwrap();
        let hk = Integration::hkcu();
        let (id, _) = hk.create_subkey(it.aumid_key()).unwrap();
        id.set_value("CustomActivator", &GUID).unwrap();
        hk.create_subkey(it.classes(&format!(r"CLSID\{GUID}\LocalServer32"))).unwrap();
        it.remove_legacy_activator().unwrap();
        assert!(!exists(&root, &format!(r"CLSID\{GUID}")));
        assert_eq!(read(&root, &format!(r"AppUserModelId\{AUMID}"), "CustomActivator"), None);
        assert_eq!(read(&root, &format!(r"AppUserModelId\{AUMID}"), "DisplayName").as_deref(), Some("Image Viewer"));
        let _ = hk.delete_subkey_all(&root);
    }

    #[test]
    fn malformed_activator_deletes_nothing() {
        let root = sandbox("malformed");
        let it = Integration::new(&root);
        let hk = Integration::hkcu();
        let (id, _) = hk.create_subkey(it.aumid_key()).unwrap();
        id.set_value("CustomActivator", &r"..\..\Software").unwrap();
        hk.create_subkey(it.classes(&format!(r"CLSID\{GUID}"))).unwrap();
        it.remove_legacy_activator().unwrap();
        assert_eq!(read(&root, &format!(r"AppUserModelId\{AUMID}"), "CustomActivator").as_deref(), Some(r"..\..\Software"));
        assert!(exists(&root, &format!(r"CLSID\{GUID}")));
        assert!(!is_guid(&format!("{{{}}}", "g".repeat(36))));
        let _ = hk.delete_subkey_all(&root);
    }

    #[test]
    fn unregister_removes_everything_it_wrote() {
        let root = sandbox("unregister");
        let it = Integration::new(&root);
        it.register(Path::new(r"C:\Apps\ImageViewer.exe")).unwrap();
        it.unregister().unwrap();
        assert!(!exists(&root, PROTOCOL));
        assert!(!exists(&root, &format!(r"AppUserModelId\{AUMID}")));
        it.unregister().unwrap();
        let _ = Integration::hkcu().delete_subkey_all(&root);
    }

    #[test]
    fn legacy_stub_only_beside_the_current_folder() {
        let root = Path::new(r"C:\Users\u\AppData\Local\Dragon.ImageViewer");
        assert_eq!(legacy_stub(&root.join("current").join("ImageViewer.exe")), Some(root.join("ImageViewer.exe")));
        assert_eq!(legacy_stub(Path::new(r"D:\tools\ImageViewer.exe")), None);
        assert_eq!(legacy_stub(Path::new("ImageViewer.exe")), None);
    }

    #[test]
    fn associations_only_for_a_real_release_install() {
        assert!(should_register(false, true));
        assert!(!should_register(true, true)); // debug build
        assert!(!should_register(false, false)); // loose copy or portable zip
    }

    #[test]
    fn nsis_location_matching() {
        let exe = Path::new(r"C:\Apps\Image Viewer\ImageViewer.exe");
        assert!(nsis_location_matches(Some(r"C:\Apps\Image Viewer"), exe));
        assert!(nsis_location_matches(Some(r"c:\apps\image viewer\"), exe));
        assert!(!nsis_location_matches(Some(r"C:\Apps\Image Viewer"), Path::new(r"C:\Apps\Image Viewer\sub\ImageViewer.exe")));
        assert!(!nsis_location_matches(Some(r"C:\Apps\Image"), exe));
        assert!(!nsis_location_matches(None, exe));
        assert!(!nsis_location_matches(Some(""), exe));
    }

    #[test]
    fn setup_actions() {
        let args = |a: &[&str]| a.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(setup_action(&args(&["--register"])), Some(SetupAction::Register));
        assert_eq!(setup_action(&args(&["--unregister"])), Some(SetupAction::Unregister));
        for none in [&[][..], &["--REGISTER"], &[r"C:\a.jpg"], &["--register-x"]] {
            assert_eq!(setup_action(&args(none)), None);
        }
    }

    #[test]
    fn velopack_is_skipped_on_a_non_unicode_argument() {
        use std::os::windows::ffi::OsStringExt;
        assert!(velopack_safe(&[]));
        assert!(velopack_safe(&["--veloapp-install".into(), "2.0.0".into()]));
        assert!(velopack_safe(&[r"C:\photos\a.jpg".into()]));
        assert!(!velopack_safe(&[std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x62])]));
    }
}
