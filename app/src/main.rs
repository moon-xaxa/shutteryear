//! The window. The interface is the same file as in the Python version, the work is done by shutteryear-core.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no black console window

use serde_json::{Value, json};
use shutteryear_core::paths::{to_name, to_text};
use shutteryear_core::plan::REPORTS;
use shutteryear_core::session::Session;
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, State, Window, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

/// Every request of the interface.
#[tauri::command]
async fn api(app: AppHandle, session: State<'_, Session>, name: String, body: Value) -> Result<Value, ()> {
    Ok(match name.as_str() {
        "pick" => pick(&app, &body),
        "open" => open(&app, &session, body["reports"] == true),
        "quit" if session.is_busy() => json!({ "problem": "busy" }),
        "quit" => {
            app.exit(0);
            json!({})
        }
        _ => session.call(&name, &body),
    })
}

/// Folder window of the system.
fn pick(app: &AppHandle, body: &Value) -> Value {
    let text = |name: &str| body[name].as_str().unwrap_or_default();
    let mut dialog = app.dialog().file().set_title(text("title")).set_can_create_directories(true);
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&window);
    }
    if !text("start").is_empty() {
        dialog = dialog.set_directory(to_name(text("start")));
    }
    let path = dialog.blocking_pick_folder().and_then(|p| p.into_path().ok());
    json!({ "path": path.map(|p| to_text(p.as_os_str())).unwrap_or_default() })
}

/// Only folders this program wrote to, never a path from the interface.
fn open(app: &AppHandle, session: &Session, reports: bool) -> Value {
    if let Some(target) = session.target() {
        let folder = if reports { target.join(REPORTS) } else { target };
        if folder.is_dir() {
            let _ = app.opener().open_path(folder.to_string_lossy(), None::<&str>);
        }
    }
    json!({})
}

fn on_event(window: &Window, event: &WindowEvent) {
    match event {
        // The interface asks first, then stops the work after the current file and quits.
        WindowEvent::CloseRequested { api, .. } if window.state::<Session>().is_busy() => {
            api.prevent_close();
            let _ = window.emit("close", ());
        }
        WindowEvent::DragDrop(DragDropEvent::Drop { paths, position }) => {
            if let Some(folder) = paths.iter().find(|p| p.is_dir()) {
                let at = position.to_logical::<f64>(window.scale_factor().unwrap_or(1.0));
                let _ = window.emit("drop", json!({ "path": to_text(folder.as_os_str()), "x": at.x, "y": at.y }));
            }
        }
        _ => {}
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(Session::default())
        .invoke_handler(tauri::generate_handler![api])
        .on_window_event(on_event)
        .run(tauri::generate_context!())
        .expect("the window could not be opened");
}
