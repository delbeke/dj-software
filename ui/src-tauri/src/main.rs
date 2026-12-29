//! The desktop window. The page talks to the host on localhost. This process
//! does not open the database or the sound card. The dialog plugin is the
//! system's file picker: the page sends the chosen paths to the host.
//!
//! A release build also starts the host, without a console, and stops it when
//! the window closes. A window that crashes leaves the host playing, and the
//! next one finds it there.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(debug_assertions))]
mod host;

fn main() {
    // Two windows would both follow the LOAD buttons.
    #[cfg(not(debug_assertions))]
    let Some(_only) = host::only_window() else {
        return;
    };
    #[cfg(not(debug_assertions))]
    host::start();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .build(tauri::generate_context!())
        .expect("the window failed to open");
    app.run(|_app, _event| {
        #[cfg(not(debug_assertions))]
        if let tauri::RunEvent::Exit = _event {
            host::stop();
        }
    });
}
