fn main() {
    // Use CARGO_CFG_TARGET_OS (not #[cfg(target_os)]) so cross-compiling from Windows
    // to Linux (e.g. aarch64-unknown-linux-gnu for Phytium/Kylin) does NOT compile Windows SEH C code.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        cc::Build::new()
            .file("src/seh_wrapper.c")
            .compile("seh_wrapper");
    }

    #[cfg(feature = "tauri-app")]
    {
        tauri_build::build();
    }
}
