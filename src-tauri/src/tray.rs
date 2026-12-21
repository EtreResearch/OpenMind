use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};

use crate::state::AppState;

const TRAY_ID: &str = "main";

pub struct TrayItems {
    pub toggle: MenuItem<Wry>,
}

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, "toggle", "Start recording", true, None::<&str>)?;
    let show = MenuItem::with_id(app, "show", "Open OpenMind", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit OpenMind", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&toggle, &PredefinedMenuItem::separator(app)?, &show, &quit])?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(app.default_window_icon().cloned().expect("app icon"))
        .tooltip("OpenMind")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "toggle" => toggle_recording(app),
            "show" => show_main(app),
            "quit" => {
                if app.state::<AppState>().is_recording() {
                    let app = app.clone();
                    std::thread::spawn(move || {
                        let _ = crate::recording::stop(&app);
                        app.exit(0);
                    });
                } else {
                    app.exit(0);
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    app.manage(TrayItems { toggle });
    Ok(())
}

pub fn toggle_recording(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let recording = app.state::<AppState>().is_recording();
        let result = if recording {
            crate::recording::stop(&app).map(|m| m.id)
        } else {
            crate::recording::start(&app, None, None).map(|m| m.id)
        };
        match result {
            Ok(id) => {
                let _ = app.emit("navigate-meeting", id);
            }
            Err(e) => {
                let _ = app.emit("app-error", format!("{e:#}"));
                show_main(&app);
            }
        }
    });
}

/// Update tray text after the recording state changes.
pub fn refresh(app: &AppHandle) {
    let recording = app.state::<AppState>().is_recording();
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.toggle.set_text(if recording { "Stop recording" } else { "Start recording" });
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(if recording { "OpenMind: recording" } else { "OpenMind" }));
    }
}
