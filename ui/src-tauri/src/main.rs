//! The desktop window. The page talks to the host on localhost. This process
//! does not open the database or the sound card.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("the window failed to open");
}
