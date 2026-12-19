//! Build script: compile the vendored sonform-facet C++ shim
//! (`cxx/facet_shim.cpp`, wrapping `cxx/facet/FacetEngine.h`) and link it.
//!
//! The host toolchain here is `x86_64-pc-windows-gnu`, so `cc` drives the
//! MinGW g++ found on PATH (or `$GP_FACET_CXX`). Set `GP_FACET_CXX` to a
//! compiler path when g++ is not on PATH. Without cfg the crate still builds
//! on non-Windows targets by skipping the shim (the Rust side feature-gates
//! the FFI the same way `facet.rs` does).

use std::path::PathBuf;

fn compiler() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("GP_FACET_CXX") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    // Bundled-with-this-repo convenience: a WinLibs MinGW dropped next to the
    // repo during prototyping. PATH lookup also covers a system install.
    for cand in [
        "E:/facet-proto/tools/winlibs/mingw64/bin/g++.exe",
        "C:/Program Files/WinLibs/bin/g++.exe",
    ] {
        if std::path::Path::new(cand).exists() {
            return Some(PathBuf::from(cand));
        }
    }
    None
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(facet_linked)");
    println!("cargo:rerun-if-changed=cxx/facet_shim.cpp");
    println!("cargo:rerun-if-changed=cxx/facet_shim.h");
    println!("cargo:rerun-if-changed=cxx/facet");
    println!("cargo:rerun-if-env-changed=GP_FACET_CXX");

    let shim = PathBuf::from("cxx/facet_shim.cpp");
    if !shim.exists() {
        return;
    }
    // The engine is header-only C++17; compile the shim as a static lib.
    // `-fno-exceptions -fno-rtti` mirrors the engine's real-time assumptions.
    let mut build = cc::Build::new();
    build
        .file("cxx/facet_shim.cpp")
        .cpp(true)
        .include("cxx")
        .std("c++17")
        .flag("-O2")
        .flag("-fno-exceptions")
        .flag("-fno-rtti")
        .warnings(false);
    if let Some(gxx) = compiler() {
        // A configured MinGW g++ brings its matching binutils with it. Point
        // cc at its ar as well: otherwise a g++ outside PATH lets compilation
        // of the shim start and then silently falls back to SoundFont-only.
        build.compiler(&gxx);
        if let Some(dir) = gxx.parent() {
            for name in ["ar.exe", "ar"] {
                let candidate = dir.join(name);
                if candidate.exists() {
                    build.archiver(candidate);
                    break;
                }
            }
        }
    }
    match build.try_compile("facet_shim") {
        Ok(()) => {
            println!("cargo:rustc-cfg=facet_linked");
        }
        Err(e) => {
            if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
                panic!("Facet build failed: {e}");
            }
            // Non-fatal: the facet module falls back to "source unavailable"
            // and the SoundFont keeps playing. CI without a C++ compiler
            // must still build the rest of the app.
            println!("cargo:warning=facet shim not compiled ({e}); GP Studio will use the SoundFont only");
        }
    }
}
