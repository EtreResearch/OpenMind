fn main() {
    // sherpa-onnx / ONNX Runtime ship as shared libraries: next to the executable in development
    // and on Windows, in Contents/Frameworks inside the macOS app bundle, and in /usr/lib/openmind
    // in Linux packages (see scripts/stage-native-libs.mjs).
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => {
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/../lib/openmind");
        }
        Ok("macos") => {
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path");
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path/../Frameworks");
        }
        _ => {}
    }
    tauri_build::build()
}
