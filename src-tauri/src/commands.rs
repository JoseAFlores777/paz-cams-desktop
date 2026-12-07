//! Comandos Tauri expuestos al frontend.
//! Desde React: `import { invoke } from '@tauri-apps/api/core'`
//! `await invoke('list_cameras')`

use crate::autotrack::{AutoTracker, FollowState, Guide};
use crate::db::{Camera, CameraPreset, DetectionEvent};
use crate::discovery::{self, DiscoveredCamera};
use crate::tracker::TrackerManager;
use crate::visca::{pan_tilt, pan_tilt_home, pan_tilt_stop, recall_preset, set_preset, zoom_stop, zoom_tele, zoom_wide, PtzDirection};
use crate::visca_client;
use crate::AppState;
use serde::Deserialize;
use tauri::State;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn find_camera(state: &AppState, id: &str) -> Result<Camera, String> {
    state
        .db
        .get_camera(id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())
}

/// Un movimiento manual (joystick, home, preset) le quita la cámara al
/// seguimiento: el operador siempre manda.
async fn take_manual_control(auto: &AutoTracker, cam: &Camera, reason: &str) {
    auto.release(&cam.slug, Some(reason.to_string())).await;
}

// ---------- Cameras ----------

#[tauri::command]
pub fn list_cameras(state: State<AppState>) -> Result<Vec<Camera>, String> {
    state.db.list_cameras().map_err(err)
}

#[tauri::command]
pub fn get_camera(id: String, state: State<AppState>) -> Result<Option<Camera>, String> {
    state.db.get_camera(&id).map_err(err)
}

#[tauri::command]
pub fn create_camera(camera: Camera, state: State<AppState>) -> Result<Camera, String> {
    state.db.create_camera(camera).map_err(err)
}

#[tauri::command]
pub fn update_camera(camera: Camera, state: State<AppState>) -> Result<(), String> {
    state.db.update_camera(&camera).map_err(err)
}

#[tauri::command]
pub fn delete_camera(id: String, state: State<AppState>) -> Result<(), String> {
    state.db.delete_camera(&id).map_err(err)
}

// ---------- PTZ Control ----------

#[derive(Deserialize)]
pub struct MoveArgs {
    pub camera_id: String,
    pub direction: PtzDirection,
    pub pan_speed: Option<u8>,
    pub tilt_speed: Option<u8>,
}

#[tauri::command]
pub async fn ptz_move(
    args: MoveArgs,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &args.camera_id)?;
    if !cam.ptz_enabled {
        return Err("PTZ no habilitado en esta cámara".into());
    }
    take_manual_control(&auto, &cam, "Control manual").await;
    let cmd = pan_tilt(
        args.direction,
        args.pan_speed.unwrap_or(12),
        args.tilt_speed.unwrap_or(12),
    );
    visca_client::send(&cam.ip_address, cam.visca_port, &cmd)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn ptz_stop(camera_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let cam = state
        .db
        .get_camera(&camera_id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())?;
    visca_client::send(&cam.ip_address, cam.visca_port, &pan_tilt_stop())
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn ptz_zoom_in(camera_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let cam = state
        .db
        .get_camera(&camera_id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())?;
    visca_client::send(&cam.ip_address, cam.visca_port, &zoom_tele())
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn ptz_zoom_out(camera_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let cam = state
        .db
        .get_camera(&camera_id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())?;
    visca_client::send(&cam.ip_address, cam.visca_port, &zoom_wide())
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn ptz_zoom_stop(camera_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let cam = state
        .db
        .get_camera(&camera_id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())?;
    visca_client::send(&cam.ip_address, cam.visca_port, &zoom_stop())
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn ptz_home(
    camera_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    take_manual_control(&auto, &cam, "Control manual").await;
    visca_client::send(&cam.ip_address, cam.visca_port, &pan_tilt_home())
        .await
        .map_err(err)
}

// ---------- Presets ----------

#[tauri::command]
pub fn list_presets(camera_id: String, state: State<AppState>) -> Result<Vec<CameraPreset>, String> {
    state.db.list_presets(&camera_id).map_err(err)
}

#[derive(Deserialize)]
pub struct SavePresetArgs {
    pub camera_id: String,
    pub preset_number: u8,
    pub name: String,
    pub description: Option<String>,
}

#[tauri::command]
pub async fn save_preset(
    args: SavePresetArgs,
    state: State<'_, AppState>,
) -> Result<CameraPreset, String> {
    let cam = state
        .db
        .get_camera(&args.camera_id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())?;

    // 1. Guardar en la cámara física
    visca_client::send(
        &cam.ip_address,
        cam.visca_port,
        &set_preset(args.preset_number),
    )
    .await
    .map_err(err)?;

    // 2. Persistir metadata local
    state
        .db
        .create_preset(CameraPreset {
            id: String::new(),
            camera_id: args.camera_id,
            preset_number: args.preset_number,
            name: args.name,
            description: args.description,
            created_at: chrono::Utc::now(),
        })
        .map_err(err)
}

#[tauri::command]
pub async fn recall_preset_cmd(
    camera_id: String,
    preset: u8,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    take_manual_control(&auto, &cam, "Se llamó un preset").await;
    visca_client::send(&cam.ip_address, cam.visca_port, &recall_preset(preset))
        .await
        .map_err(err)
}

#[tauri::command]
pub fn delete_preset(id: String, state: State<AppState>) -> Result<(), String> {
    state.db.delete_preset(&id).map_err(err)
}

// ---------- Tracking ----------

#[tauri::command]
pub async fn start_tracker(
    camera_id: String,
    tracker: State<'_, TrackerManager>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let cam = state
        .db
        .get_camera(&camera_id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())?;
    tracker.start(&cam).await.map_err(err)
}

#[tauri::command]
pub async fn stop_tracker(
    camera_id: String,
    tracker: State<'_, TrackerManager>,
) -> Result<(), String> {
    tracker.stop(&camera_id).await.map_err(err)
}

#[tauri::command]
pub fn is_tracker_running(camera_id: String, tracker: State<TrackerManager>) -> bool {
    tracker.is_running(&camera_id)
}

// ---------- Seguir con un clic ----------

/// Empieza a seguir a la persona `track_id` (el número que muestra su caja).
/// Si se pierde de vista, la cámara va a `lost_preset`, si se indica.
/// Mientras su pecho esté dentro de `guide` (el cuadro guía; sin él, el de
/// fábrica), la cámara no se mueve.
/// El zoom manual no interrumpe el seguimiento; el joystick, home y los
/// presets sí.
#[tauri::command]
pub async fn follow_target(
    camera_id: String,
    track_id: u32,
    lost_preset: Option<u8>,
    guide: Option<Guide>,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.follow(&cam, track_id, lost_preset, guide.unwrap_or_default()).await
}

/// El operador movió o cambió de tamaño el cuadro guía: vale desde ya para
/// el seguimiento en curso.
#[tauri::command]
pub async fn set_follow_guide(
    camera_id: String,
    guide: Guide,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.set_guide(&cam.slug, guide).await;
    Ok(())
}

/// El operador cambió adónde ir si se pierde de vista: vale desde ya para el
/// seguimiento en curso.
#[tauri::command]
pub async fn set_follow_lost_preset(
    camera_id: String,
    lost_preset: Option<u8>,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.set_lost_preset(&cam.slug, lost_preset).await;
    Ok(())
}

#[tauri::command]
pub async fn release_target(
    camera_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.release(&cam.slug, None).await;
    Ok(())
}

#[tauri::command]
pub async fn get_follow_state(
    camera_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<FollowState, String> {
    let cam = find_camera(&state, &camera_id)?;
    Ok(auto.state(&cam.slug).await)
}

// ---------- Streams ----------

#[tauri::command]
pub async fn reload_streams(
    go2rtc: State<'_, crate::go2rtc::Go2rtcManager>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let cams = state.db.list_cameras().map_err(err)?;
    go2rtc.reload(&cams).await.map_err(err)
}

/// Recibe el offer SDP del WebView y devuelve el answer de go2rtc. La
/// negociación pasa por aquí porque go2rtc no manda cabeceras CORS.
#[tauri::command]
pub async fn webrtc_offer(slug: String, sdp: String) -> Result<String, String> {
    crate::go2rtc::webrtc_offer(&slug, &sdp).await.map_err(err)
}

// ---------- Events ----------

#[tauri::command]
pub fn list_events(
    camera_slug: Option<String>,
    label: Option<String>,
    limit: Option<i64>,
    state: State<AppState>,
) -> Result<Vec<DetectionEvent>, String> {
    state
        .db
        .list_events(camera_slug.as_deref(), label.as_deref(), limit.unwrap_or(100))
        .map_err(err)
}

// ---------- Discovery ----------

#[tauri::command]
pub async fn discover_cameras() -> Result<Vec<DiscoveredCamera>, String> {
    discovery::discover().await.map_err(err)
}
