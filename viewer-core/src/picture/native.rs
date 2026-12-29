//! Loading of the DLLs bundled with the app.

use std::path::PathBuf;

use libloading::Library;
use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library as WindowsLibrary};

/// Loads the bundled DLL `name` by absolute path; the DLLs it depends on are looked up in its own folder first.
pub(super) fn load(name: &str) -> Result<Library, String> {
    let path = find(name)?;
    // SAFETY: loading by absolute path a build shipped with the app; its initializers are trusted.
    unsafe { WindowsLibrary::load_with_flags(&path, LOAD_WITH_ALTERED_SEARCH_PATH) }.map(Library::from).map_err(|e| format!("{name}: {e}"))
}

fn find(name: &str) -> Result<PathBuf, String> {
    let beside_exe = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(name);
    if beside_exe.is_file() {
        return Ok(beside_exe);
    }
    // Cargo gives each test executable a folder of its own, which build.rs cannot know. Debug only: a shipped exe must never look outside its folder.
    // shortcut: `cargo test --release` does not find the DLLs, copy them beside the tests if it is ever needed.
    #[cfg(debug_assertions)]
    {
        let in_repo = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), r"\..\native")).join(name);
        if in_repo.is_file() {
            return Ok(in_repo);
        }
    }
    Err(format!("{name} not found"))
}
