include!("commands.in");

fn main() {
    println!("cargo:rerun-if-changed=commands.in");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/notes.m");
        println!("cargo:rerun-if-changed=src/zoom.m");
        println!("cargo:rerun-if-changed=src/saved.m");
        println!("cargo:rerun-if-changed=src/frame.m");
        cc::Build::new()
            .file("src/notes.m")
            .file("src/zoom.m")
            .file("src/saved.m")
            .file("src/frame.m")
            .flag("-fobjc-arc")
            .compile("canopy_mac");
        println!("cargo:rustc-link-lib=framework=UserNotifications");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=WebKit");
    }
    // An iPhone's web view is WebKit too, so its https pages reach the shell through the
    // same frame answers, and it has the Mac's notification centre. It has no AppKit, so the
    // Mac's zoom keys stay out. Xcode links the app from this crate's static library, which
    // carries no list of frameworks. With modules on, each object file names its own.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        println!("cargo:rerun-if-changed=src/frame.m");
        println!("cargo:rerun-if-changed=src/phone.m");
        println!("cargo:rerun-if-changed=src/notes.m");
        cc::Build::new()
            .file("src/frame.m")
            .file("src/phone.m")
            .file("src/notes.m")
            .flag("-fobjc-arc")
            .flag("-fmodules")
            .compile("canopy_ios");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=UIKit");
        println!("cargo:rustc-link-lib=framework=UserNotifications");
        println!("cargo:rustc-link-lib=framework=WebKit");
    }
    // An Android build has push when it has the Firebase app's ids, which the repository does
    // not hold.
    println!("cargo:rustc-check-cfg=cfg(canopy_push)");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        let ids = "gen/android/app/google-services.json";
        println!("cargo:rerun-if-changed={ids}");
        if std::path::Path::new(ids).exists() {
            println!("cargo:rustc-cfg=canopy_push");
        }
    }
    let names: Vec<&'static str> = SCREEN_COMMANDS
        .iter()
        .chain(BRIDGE_COMMANDS)
        .chain(PUSH_COMMANDS)
        .chain(ANDROID_COMMANDS)
        .chain(DEBUG_COMMANDS)
        .copied()
        .collect();
    let manifest = tauri_build::AppManifest::new().commands(names.leak());
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("tauri-build failed");
}
