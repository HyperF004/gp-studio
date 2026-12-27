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

fn embed_windows_icon() {
    use std::process::Command;
    println!("cargo:rerun-if-changed=../../assets/gp-studio-logo-v3.ico");
    println!("cargo:rerun-if-changed=icon.rc");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let target = std::env::var("TARGET").unwrap();
    let (mut cmd, resource) = if target.ends_with("-msvc") {
        let mut rc = cc::windows_registry::find(&target, "rc.exe")
            .unwrap_or_else(|| Command::new("rc.exe"));
        let file = out.join("icon.res");
        rc.arg("/nologo").arg("/fo").arg(&file).arg("icon.rc");
        (rc, file)
    } else {
        println!("cargo:rerun-if-env-changed=WINDRES");
        let tool = std::env::var_os("WINDRES").unwrap_or_else(|| {
            if cfg!(windows) { "windres".into() } else { "x86_64-w64-mingw32-windres".into() }
        });
        let file = out.join("icon.o");
        let mut rc = Command::new(tool);
        rc.args(["-i", "icon.rc", "-O", "coff", "-o"]).arg(&file);
        (rc, file)
    };
    assert!(cmd.status().expect("Windows resource compiler").success(), "icon compilation failed");
    println!("cargo:rustc-link-arg-bin=gp-studio={}", resource.display());
}

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_windows_icon();
    }
    geoff_samples();
    println!("cargo::rustc-check-cfg=cfg(facet_linked)");
    println!("cargo:rerun-if-changed=cxx/facet_shim.cpp");
    println!("cargo:rerun-if-changed=cxx/facet_shim.h");
    println!("cargo:rerun-if-changed=cxx/facet");
    println!("cargo:rerun-if-changed=cxx/cab");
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
    let mut cab = cc::Build::new();
    cab.cpp(true).std("c++20").file("cxx/cab/UserIRLoader.cpp");
    if let Some(gxx) = compiler() {
        if let Some(dir) = gxx.parent() {
            if dir.join("ar.exe").exists() { cab.archiver(dir.join("ar.exe")); }
        }
        cab.compiler(gxx);
    }
    cab.compile("cabinet");
    match build.try_compile("facet_shim") {
        Ok(()) => {
            println!("cargo:rustc-cfg=facet_linked");
            // The shim is C++; the Rust link line needs the C++ runtime.
            println!("cargo:rustc-link-lib=stdc++");
        }
        Err(e) => {
            // Non-fatal: the facet module falls back to "source unavailable"
            // and the SoundFont keeps playing. CI without a C++ compiler
            // must still build the rest of the app.
            println!("cargo:warning=facet shim not compiled ({e}); GP Studio will use the SoundFont only");
        }
    }
}

// Only the fixed per-string regions used by Geoff's Guitar DI v1.0.
fn geoff_samples() {
    use std::{collections::BTreeMap, fs};
    let root = PathBuf::from("../../assets/geoffs-guitar-di");
    println!("cargo:rerun-if-changed={}",root.display());
    let mut entries = BTreeMap::new();
    for item in fs::read_dir(root.join("per-string")).unwrap() {
        let path = item.unwrap().path();
        if path.extension().and_then(|s|s.to_str()) != Some("sfz") { continue; }
        let string = path.file_stem().unwrap().to_str().unwrap()
            .strip_prefix("geoffs-guitar-di-").unwrap().as_bytes()[0] - b'0';
        for line in fs::read_to_string(path).unwrap().lines().filter(|l|l.starts_with("<region>")) {
            let fields: BTreeMap<_,_> = line.split_whitespace().filter_map(|s|s.split_once('=')).collect();
            let name = fields["sample"];
            let file = root.join("Samples").join(name).canonicalize().unwrap();
            let kind = match name.split_once("_f").unwrap().1.split_once('_').unwrap().1 {
                "soft.flac"=>0,"med.flac"=>1,"hard.flac"=>2,
                "mute_med.flac"=>3,"mute_hard.flac"=>4,"ho.flac"=>5,"po.flac"=>6,
                other=>panic!("Unknown sample {other}"),
            };
            let center = fields["pitch_keycenter"].parse::<u8>().unwrap();
            let db = fields["volume"].parse::<f32>().unwrap();
            let tune = fields["tune"].parse::<f32>().unwrap();
            entries.insert(name.to_owned(),format!("({string},{kind},{center},{db:?},{tune:?},include_bytes!({file:?}) as &[u8])"));
        }
    }
    assert_eq!(entries.len(),366);
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("geoff.rs"),format!("&[{}]",entries.into_values().collect::<Vec<_>>().join(",\n"))).unwrap();
}
