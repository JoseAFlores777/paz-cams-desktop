//! El Calvario Studio — Camera Management Desktop App
//! Tauri 2 + React frontend + Rust backend + Python sidecar (YOLOv8)

mod autotrack;
mod commands;
mod db;
mod discovery;
mod go2rtc;
mod group;
mod tracker;
mod overview;
mod update;
mod visca;
mod visca_client;

use crate::autotrack::AutoTracker;
use crate::db::Db;
use crate::go2rtc::Go2rtcManager;
use crate::tracker::TrackerManager;
use std::time::Duration;
use tauri::Manager;

/// Días que se guarda el historial de lo que vio el detector.
const HISTORY_DAYS: i64 = 30;

pub struct AppState {
    pub db: Db,
    /// Carpeta de datos de la app (la base, `respaldos/`).
    pub app_data: std::path::PathBuf,
    /// Qué avisar al abrir (una vez): si se actualizó o se restauró algo.
    pub notice: parking_lot::Mutex<Option<StartupNotice>>,
}

/// Lo que pasó al abrir, para avisarle al operador.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StartupNotice {
    pub update: Option<update::UpdateOutcome>,
    /// El punto de restauración al que se volvió.
    pub restored: Option<String>,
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
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // DB en app data dir del SO
            let app_data = app
                .path()
                .app_data_dir()
                .expect("no se pudo obtener app data dir");
            std::fs::create_dir_all(&app_data).ok();
            let db_path = app_data.join("paz-cams.db");
            log::info!("DB path: {:?}", db_path);

            // En pantallas chicas (una laptop de 1366×768, o una de 1080p con
            // la escala al 150%) la ventana de 1280×800 no cabe: se abre
            // maximizada.
            if let Some(win) = app.get_webview_window("main") {
                if let Ok(Some(monitor)) = win.current_monitor() {
                    let size = monitor.size().to_logical::<f64>(monitor.scale_factor());
                    if size.width < 1360.0 || size.height < 860.0 {
                        let _ = win.maximize();
                    }
                }
            }

            // Si se pidió volver a un punto de restauración, antes de abrir
            // la base.
            let restored = match update::apply_pending_restore(&app_data) {
                Ok(r) => r,
                Err(e) => {
                    log::error!("No se pudo volver al punto de restauración: {:#}", e);
                    None
                }
            };
            let db = match Db::open(db_path) {
                Ok(db) => db,
                Err(e) => {
                    // Una migración falló (la base quedó como estaba) o el
                    // archivo está dañado: se avisa y se cierra, sin tocar
                    // nada más.
                    log::error!("No se pudo abrir la base: {:#}", e);
                    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                    app.dialog()
                        .message(format!(
                            "No se pudo preparar la base de datos de esta versión.\n\n{e:#}\n\n\
                             Sus cámaras y posiciones no se perdieron: la base quedó como estaba \
                             y hay copias en la carpeta «{}» de {}. Instale la versión anterior \
                             o avise a quien mantiene la app.",
                            db::RESTORE_DIR,
                            app_data.display()
                        ))
                        .title("El Calvario Studio")
                        .kind(MessageDialogKind::Error)
                        .show(|_| std::process::exit(1));
                    return Ok(());
                }
            };
            let outcome = update::finish_pending(&app_data, &update::current_version(app.handle()));
            // El historial dura 30 días: después se borra solo.
            match db.delete_events_before(chrono::Utc::now() - chrono::Duration::days(HISTORY_DAYS)) {
                Ok(0) => {}
                Ok(n) => log::info!("Historial: se borraron {} visitas de hace más de {} días", n, HISTORY_DAYS),
                Err(e) => log::warn!("No se pudo limpiar el historial: {:#}", e),
            }
            let notice = (outcome.is_some() || restored.is_some())
                .then(|| StartupNotice { update: outcome, restored });
            app.manage(AppState {
                db: db.clone(),
                app_data: app_data.clone(),
                notice: parking_lot::Mutex::new(notice),
            });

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

            // Seguir con un clic: escucha al detector y mueve la cámara hacia
            // la persona elegida. El tic detiene la cámara si el detector deja
            // de mandar cuadros a mitad de un movimiento.
            let auto = AutoTracker::new(app.handle().clone());
            let mut rx = tracker.subscribe();
            let auto_clone = auto.clone();
            tauri::async_runtime::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(200));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        msg = rx.recv() => match msg {
                            Ok(msg) => auto_clone.handle(&msg).await,
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                log::warn!("El seguimiento se atrasó {} mensajes", n);
                            }
                            Err(_) => break,
                        },
                        _ = tick.tick() => auto_clone.tick().await,
                    }
                }
            });
            // La cámara fija es opcional: si está configurada, se abre y se
            // cargan las calibraciones; si no, todo sigue como siempre.
            let (db_o, tracker_o, auto_o) = (db.clone(), tracker.clone(), auto.clone());
            tauri::async_runtime::spawn(async move {
                commands::apply_overview(&db_o, &tracker_o, &auto_o).await;
            });
            app.manage(auto);
            app.manage(update::Updater::default());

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
            commands::camera_status,
            commands::camera_own_tracking_off,
            commands::restart_video,
            commands::clear_events,
            commands::export_backup,
            commands::import_backup,
            commands::delete_preset,
            commands::reorder_presets,
            commands::start_tracker,
            commands::stop_tracker,
            commands::is_tracker_running,
            commands::tracker_device,
            commands::follow_target,
            commands::follow_group,
            commands::set_follow_guide,
            commands::set_follow_lost_preset,
            commands::set_follow_lost_after,
            commands::set_focus_mode,
            commands::focus_now,
            commands::release_target,
            commands::get_follow_state,
            commands::get_overview,
            commands::set_overview,
            commands::list_ndi_sources,
            commands::list_webcams,
            commands::overview_calibration,
            commands::add_overview_point,
            commands::delete_overview_point,
            commands::clear_overview_points,
            commands::aim_at_overview,
            commands::reload_streams,
            commands::webrtc_offer,
            commands::list_events,
            commands::discover_cameras,
            commands::check_update,
            commands::update_status,
            commands::rename_preset,
            commands::list_preset_versions,
            commands::restore_preset_version,
            commands::reset_detectors,
            commands::download_update,
            commands::apply_update,
            commands::startup_notice,
            commands::list_restore_points,
            commands::restore_point,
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

/// Detiene los seguimientos, los trackers y go2rtc. Se puede llamar más de
/// una vez: al cerrar la ventana y otra vez al salir, la segunda no encuentra
/// nada que detener.
///
/// Solo desde código que no corre en el runtime async (eventos de ventana,
/// comandos síncronos): `block_on` dentro de una tarea async entra en
/// pánico, y con `panic = "abort"` la app se cierra sin más. Desde una
/// tarea async, `stop_sidecars_async(..).await`.
pub(crate) fn stop_sidecars(app: &tauri::AppHandle) {
    tauri::async_runtime::block_on(stop_sidecars_async(app));
}

/// Lo mismo que `stop_sidecars`, para llamarlo desde una tarea async (por
/// ejemplo antes de instalar una actualización).
pub(crate) async fn stop_sidecars_async(app: &tauri::AppHandle) {
    if let Some(auto) = app.try_state::<AutoTracker>() {
        let auto = (*auto).clone();
        auto.release_all().await;
    }
    if let Some(tracker) = app.try_state::<TrackerManager>() {
        let tm = (*tracker).clone();
        tm.stop_all().await;
    }
    if let Some(go2rtc) = app.try_state::<Go2rtcManager>() {
        go2rtc.stop();
    }
}
