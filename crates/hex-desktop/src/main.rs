#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[tauri::command]
fn protocol_version() -> u32 {
    hex_protocol::PROTOCOL_VERSION
}

fn main() -> tauri::Result<()> {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![protocol_version])
        .run(tauri::generate_context!())
}
