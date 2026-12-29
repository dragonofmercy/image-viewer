use std::path::{Path, PathBuf};
use std::{env, fs};

/// Copies `native\*.dll` next to the binaries (profile dir), where the app looks for them.
/// Debug test executables read them from `native\` directly (see `src\picture\native.rs`).
fn main() {
    let native = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("..").join("native");
    println!("cargo:rerun-if-changed={}", native.display());
    // OUT_DIR is <target>\<profile>\build\.., with a depth that depends on the Cargo version.
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let profile = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(Path::parent).expect("OUT_DIR layout");
    for entry in fs::read_dir(&native).expect("read native dir") {
        let src = entry.unwrap().path();
        if src.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
            fs::copy(&src, profile.join(src.file_name().unwrap())).unwrap_or_else(|e| panic!("copy {}: {e}", src.display()));
        }
    }
}
