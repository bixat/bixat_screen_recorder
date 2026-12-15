//! Windows: delay-load the Media Foundation DLLs. Windows N editions without
//! the Media Feature Pack have no mfplat.dll / mfreadwrite.dll; a normal
//! import would stop the whole library from loading there. Delay-loaded,
//! `is_supported()` can probe for them first and return false.
fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "windows" && env == "msvc" {
        for dll in ["mfplat.dll", "mfreadwrite.dll"] {
            println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-lib=delayimp");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
