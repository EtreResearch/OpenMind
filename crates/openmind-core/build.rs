use std::path::PathBuf;
use std::process::Command;

// sherpa-onnx and ONNX Runtime are shared libraries copied next to the executable (see
// Cargo.toml). Make the dynamic loader look there; on macOS also look in the app bundle's
// Frameworks folder, where Tauri places them.
fn main() {
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN"),
        Ok("macos") => {
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path");
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path/../Frameworks");
            if std::env::var_os("CARGO_FEATURE_WHISPER").is_some() {
                link_clang_runtime();
            }
        }
        _ => {} // Windows loads DLLs from the executable's folder.
    }
}

/// whisper.cpp's Metal backend uses Objective-C `@available(...)` checks, which compile to calls
/// to `__isPlatformVersionAtLeast` in clang's runtime library. rustc links with
/// `-nodefaultlibs`, so that library is missing unless named explicitly. Linking it without
/// bundling passes `-lclang_rt.osx` to the final link of every binary that depends on this crate.
fn link_clang_runtime() {
    let clang = std::env::var("CC").unwrap_or_else(|_| "clang".into());
    let resource_dir = Command::new(&clang)
        .arg("--print-resource-dir")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
    let Some(resource_dir) = resource_dir else {
        println!("cargo:warning=could not ask {clang} for its resource directory; clang_rt.osx not linked");
        return;
    };
    let lib_dir = resource_dir.join("lib").join("darwin");
    if !lib_dir.join("libclang_rt.osx.a").exists() {
        println!("cargo:warning=libclang_rt.osx.a not found in {}", lib_dir.display());
        return;
    }
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-lib=static:-bundle=clang_rt.osx");
}
