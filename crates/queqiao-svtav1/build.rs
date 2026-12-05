//! Builds SVT-AV1 (the bundled 4.2.0 source, hwcodec-svt-av1-src) as a static library with CMake, and the shim
//! (src/shim.c) with the C compiler, for Linux on x86-64 or AArch64 only: elsewhere the crate is empty (`svtav1` not
//! set). Needs CMake 3.16 and, on x86-64, NASM 2.14 (the assembly is most of its speed).
//!
//! The library is built for any CPU of its architecture (no -march=native: a package runs on other machines; it picks
//! its SIMD code when it starts), with RTC_BUILD (what real-time coding does not use left out, its logging quiet: the
//! agent's output stays its own), without its programs, tests or link-time optimisation.

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/shim.c");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(svtav1)");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if os != "linux" || target_env == "ohos" || !matches!(arch.as_str(), "x86_64" | "aarch64") {
        return;
    }
    let source = hwcodec_svt_av1_src::source_dir();
    // Its CMakeLists writes the library into the source folder (Bin/Release), which every build of this version
    // shares (the cargo registry): a build with other flags or another system's root put its library there, and a
    // shipping build whose objects were up to date installed that one (found 2026-12-05: the build machine's paths in
    // a package). The library goes into this build's own folder instead.
    let own = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("bin");
    let built = cmake::Config::new(&source)
        .define("CMAKE_OUTPUT_DIRECTORY", &own)
        .profile("Release")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("BUILD_APPS", "OFF")
        .define("BUILD_TESTING", "OFF")
        .define("SVT_AV1_LTO", "OFF")
        .define("NATIVE", "OFF")
        .define("RTC_BUILD", "ON")
        .define("CMAKE_POSITION_INDEPENDENT_CODE", "ON")
        .define("CMAKE_INSTALL_LIBDIR", "lib")
        .build();
    let lib: PathBuf = built.join("lib");
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=SvtAv1Enc");
    cc::Build::new()
        .file("src/shim.c")
        .include(source.join("Source/API"))
        .define("RTC_BUILD", "1")
        .warnings(true)
        .compile("queqiao_svtav1_shim");
    // The shim calls the library: it is linked after it.
    println!("cargo:rustc-link-lib=static=SvtAv1Enc");
    println!("cargo:rustc-link-lib=dylib=pthread");
    println!("cargo:rustc-link-lib=dylib=m");
    println!("cargo:rustc-cfg=svtav1");
}
