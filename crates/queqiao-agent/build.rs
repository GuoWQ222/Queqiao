//! Embeds Queqiao's icon (assets\queqiao.ico) and version information (publisher, description, version) and a manifest asking for Common Controls 6, so the tray menu, the session banner and the consent
//! prompt have the current Windows look (without it, Windows draws the controls in the Windows 2000 style). On macOS,
//! the weak link to ScreenCaptureKit.

include!("../../assets/icon/embed.rs");

fn main() {
    embed_icon("Queqiao");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
    // macOS: ScreenCaptureKit (capture, the system's sound) linked weakly, so the programs also start on macOS 11 and
    // 12.0-12.2, which lack it (capture then uses CGDisplayStream). For every target of this package (the agent, its
    // tests).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
