pub mod addr;
pub mod config;

/// Builds the app and runs it. It opens no window and registers no commands yet.
pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("canopy failed to start");
}
