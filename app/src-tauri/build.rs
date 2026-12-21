include!("commands.in");

fn main() {
    println!("cargo:rerun-if-changed=commands.in");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/notes.m");
        println!("cargo:rerun-if-changed=src/zoom.m");
        println!("cargo:rerun-if-changed=src/frame.m");
        cc::Build::new()
            .file("src/notes.m")
            .file("src/zoom.m")
            .file("src/frame.m")
            .flag("-fobjc-arc")
            .compile("canopy_mac");
        println!("cargo:rustc-link-lib=framework=UserNotifications");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=WebKit");
    }
    let names: Vec<&'static str> = SCREEN_COMMANDS
        .iter()
        .chain(BRIDGE_COMMANDS)
        .chain(DEBUG_COMMANDS)
        .copied()
        .collect();
    let manifest = tauri_build::AppManifest::new().commands(names.leak());
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("tauri-build failed");
}
