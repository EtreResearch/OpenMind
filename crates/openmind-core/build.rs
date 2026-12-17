// sherpa-onnx and ONNX Runtime are shared libraries copied next to the executable (see
// Cargo.toml). Make the dynamic loader look there; on macOS also look in the app bundle's
// Frameworks folder, where Tauri places them.
fn main() {
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN"),
        Ok("macos") => {
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path");
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path/../Frameworks");
        }
        _ => {} // Windows loads DLLs from the executable's folder.
    }
}
