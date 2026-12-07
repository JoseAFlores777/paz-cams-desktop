//! Paz Ópticas — Camera Management Desktop App
//! Tauri 2 + React frontend + Rust backend + Python sidecar (YOLOv8)

mod autotrack;
mod commands;
mod db;
mod discovery;
mod go2rtc;
mod tracker;
mod visca;
mod visca_client;

use crate::autotrack::AutoTracker;
use crate::db::Db;
use crate::go2rtc::Go2rtcManager;
use crate::tracker::TrackerManager;
use std::sync::Arc;
use tauri::Manager;

pub struct AppState {
    pub db: Db,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .setup(|app| {
            // DB en app data dir del SO
            let app_data = app
                .path()
                .app_data_dir()
                .expect("no se pudo obtener app data dir");
            std::fs::create_dir_all(&app_data).ok();
            let db_path = app_data.join("paz-cams.db");
            log::info!("DB path: {:?}", db_path);

            let db = Db::open(db_path).expect("No se pudo abrir SQLite");
            app.manage(AppState { db: db.clone() });

            let tracker = TrackerManager::new(app.handle().clone(), db.clone());
            app.manage(tracker.clone());

            // go2rtc: media server local para WebRTC de baja latencia
            let go2rtc_config = app_data.join("go2rtc.yaml");
            let go2rtc = Go2rtcManager::new(app.handle().clone(), go2rtc_config);
            let go2rtc_clone = go2rtc.clone();
            let db_for_go2rtc = db.clone();
            tauri::async_runtime::spawn(async move {
                if let Ok(cams) = db_for_go2rtc.list_cameras() {
                    if let Err(e) = go2rtc_clone.start(&cams).await {
                        log::error!("No pude lanzar go2rtc: {}", e);
                    }
                }
            });
            app.manage(go2rtc);

            // Auto-tracker: escucha eventos del bus, manda comandos VISCA
            let auto = AutoTracker::default();
            let app_handle = app.handle().clone();
            let mut rx = tracker.subscribe();
            let auto_clone = auto.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(msg) => {
                            // Re-leemos cámaras en cada batch para reflejar cambios
                            // de configuración sin reiniciar el bus.
                            if let Some(state) = app_handle.try_state::<AppState>() {
                                if let Ok(cams) = state.db.list_cameras() {
                                    auto_clone.handle(&msg, &cams).await;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            log::warn!("Auto-tracker se atrasó {} mensajes", n);
                        }
                        Err(_) => break,
                    }
                }
            });
            app.manage(Arc::new(auto));

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                stop_sidecars(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_cameras,
            commands::get_camera,
            commands::create_camera,
            commands::update_camera,
            commands::delete_camera,
            commands::ptz_move,
            commands::ptz_stop,
            commands::ptz_zoom_in,
            commands::ptz_zoom_out,
            commands::ptz_zoom_stop,
            commands::ptz_home,
            commands::list_presets,
            commands::save_preset,
            commands::recall_preset_cmd,
            commands::delete_preset,
            commands::start_tracker,
            commands::stop_tracker,
            commands::is_tracker_running,
            commands::reload_streams,
            commands::webrtc_offer,
            commands::list_events,
            commands::discover_cameras,
        ])
        .build(tauri::generate_context!())
        .expect("error al iniciar la aplicación")
        .run(|app, event| {
            // Cmd+Q (y "Salir" del menú o del Dock) cierra la app sin pasar
            // por CloseRequested de la ventana: sin esto go2rtc quedaba vivo.
            if let tauri::RunEvent::Exit = event {
                stop_sidecars(app);
            }
        });
}

/// Detiene los trackers y go2rtc. Se puede llamar más de una vez: al cerrar
/// la ventana y otra vez al salir, la segunda no encuentra nada que detener.
fn stop_sidecars(app: &tauri::AppHandle) {
    if let Some(tracker) = app.try_state::<TrackerManager>() {
        let tm = (*tracker).clone();
        tauri::async_runtime::block_on(async move {
            tm.stop_all().await;
        });
    }
    if let Some(go2rtc) = app.try_state::<Go2rtcManager>() {
        go2rtc.stop();
    }
}
