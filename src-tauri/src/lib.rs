mod commands;
mod detection;
mod recording;
mod state;
mod tray;
mod updates;

use openmind_core::paths::Paths;
use tauri::Manager;

pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,openmind_core=info")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| tray::show_main(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let paths = match std::env::var("OPENMIND_DATA_DIR") {
                Ok(dir) => Paths::at(dir)?,
                Err(_) => Paths::at(app.path().app_local_data_dir()?)?,
            };
            // Let the webview play meeting audio wherever the data lives.
            let _ = app.asset_protocol_scope().allow_directory(paths.meetings_dir(), true);
            log::info!("data directory: {}", paths.root.display());
            app.manage(state::AppState::new(paths, app.path().resource_dir()?.join("llm"))?);

            tray::create(app.handle())?;
            recording::recover(app.handle());
            detection::spawn(app.handle().clone());
            updates::manage(app.handle());
            updates::spawn_checks(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps OpenMind running in the tray (recordings continue).
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::check_for_update,
            commands::install_update,
            commands::get_settings,
            commands::save_settings,
            commands::list_audio_devices,
            commands::list_models,
            commands::download_model,
            commands::delete_model,
            commands::import_model,
            commands::start_recording,
            commands::stop_recording,
            commands::keep_recording,
            commands::pause_recording,
            commands::recording_status,
            commands::import_audio,
            commands::retranscribe,
            commands::list_meetings,
            commands::get_meeting,
            commands::rename_meeting,
            commands::set_meeting_notes,
            commands::delete_meeting,
            commands::saved_audio_usage,
            commands::delete_saved_audio,
            commands::update_segment,
            commands::rename_speaker,
            commands::set_segment_speaker,
            commands::search,
            commands::export_meeting,
            commands::summarize_meeting,
            commands::llm_models,
            commands::get_chat,
            commands::clear_chat,
            commands::ask,
            commands::upcoming_events,
            commands::refresh_calendar,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OpenMind")
        .run(|app, event| {
            // macOS: clicking the Dock icon re-opens the hidden window.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                tray::show_main(app);
            }
            if let tauri::RunEvent::Exit = event {
                app.state::<state::AppState>().ai.stop();
            }
        });
}
