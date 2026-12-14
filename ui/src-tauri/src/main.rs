//! The desktop window. The page talks to the host on localhost. This process
//! does not open the database or the sound card. The dialog plugin is the
//! system's file picker: the page sends the chosen paths to the host.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .run(tauri::generate_context!())
        .expect("the window failed to open");
}
