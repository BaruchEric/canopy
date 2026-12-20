include!("commands.in");

fn main() {
    println!("cargo:rerun-if-changed=commands.in");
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
