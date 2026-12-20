//! Comandos Tauri expuestos al frontend.
//! Desde React: `import { invoke } from '@tauri-apps/api/core'`
//! `await invoke('list_cameras')`

use crate::autotrack::{AutoTracker, FollowState, Guide};
use crate::db::{PresetVersion, Backup, Camera, CameraPreset, Db, DetectionEvent, ImportSummary, OverviewCamera, OverviewPoint};
use crate::overview::{self, Calibration, CalibrationSummary, OVERVIEW_SLUG};
use crate::discovery::{self, DiscoveredCamera};
use crate::go2rtc::Go2rtcManager;
use crate::tracker::TrackerManager;
use crate::visca::{
    pan_tilt_absolute, zoom_direct, af_sensitivity, focus_auto, focus_manual, focus_snap, AfSensitivity, own_tracking_off, pan_tilt, pan_tilt_inquiry, parse_pan_tilt_position, parse_zoom_position, pan_tilt_home, pan_tilt_stop, preset_speed, recall_preset, set_preset,
    zoom_inquiry, zoom_stop, zoom_tele, zoom_tele_speed, zoom_wide, zoom_wide_speed, PtzDirection,
    PRESET_SPEED_GENTLE, PRESET_SPEED_NORMAL, ZOOM_SPEED_GENTLE,
};
use crate::visca_client::{self, Reply};
use crate::update::{self, RestorePoint, UpdateInfo, UpdateStatus, Updater};
use crate::{AppState, StartupNotice};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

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

/// Cuánto esperar a que la cámara diga si aceptó una orden. En la LAN
/// contesta en 30-80 ms.
const REPLY_TIMEOUT: Duration = Duration::from_millis(700);

/// Empieza así el error de una orden que la cámara rechazó por "no
/// ejecutable": la interfaz ofrece apagar el seguimiento propio de la cámara.
pub const CANNOT_OBEY: &str = "La cámara no puede obedecer ahora";

/// Manda una orden suelta y traduce lo que contesta la cámara a palabras del
/// operador.
async fn send_checked(cam: &Camera, cmd: &[u8]) -> Result<(), String> {
    match visca_client::command(&cam.ip_address, cam.visca_port, cmd, REPLY_TIMEOUT).await {
        Ok(Reply::Accepted) => Ok(()),
        Ok(Reply::Rejected(0x41)) => Err(format!(
            "{}. Si tiene encendido su propio seguimiento automático, apágalo.",
            CANNOT_OBEY
        )),
        Ok(Reply::Rejected(code)) => {
            log::warn!("{} rechazó una orden (error {:02x})", cam.slug, code);
            Err("La cámara no aceptó la orden.".into())
        }
        Err(e) => {
            log::warn!("{}: {:#}", cam.slug, e);
            Err("La cámara no contesta. Revisa que esté encendida y conectada a la red.".into())
        }
    }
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
    // Ese nombre interno es de la cámara fija en los mensajes del detector.
    if camera.slug == OVERVIEW_SLUG {
        return Err("Ese nombre interno está reservado para la cámara fija.".into());
    }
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

/// `gentle`: despacio, para la cámara al aire (modo Suave, Shift).
#[tauri::command]
pub async fn ptz_zoom_in(
    camera_id: String,
    gentle: Option<bool>,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.manual_zoom(&cam.slug).await;
    let cmd = if gentle.unwrap_or(false) { zoom_tele_speed(ZOOM_SPEED_GENTLE) } else { zoom_tele() };
    visca_client::send(&cam.ip_address, cam.visca_port, &cmd)
        .await
        .map_err(err)
}

/// `gentle`: despacio, para la cámara al aire (modo Suave, Shift).
#[tauri::command]
pub async fn ptz_zoom_out(
    camera_id: String,
    gentle: Option<bool>,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.manual_zoom(&cam.slug).await;
    let cmd = if gentle.unwrap_or(false) { zoom_wide_speed(ZOOM_SPEED_GENTLE) } else { zoom_wide() };
    visca_client::send(&cam.ip_address, cam.visca_port, &cmd)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn ptz_zoom_stop(
    camera_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = state
        .db
        .get_camera(&camera_id)
        .map_err(err)?
        .ok_or_else(|| "Cámara no encontrada".to_string())?;
    visca_client::send(&cam.ip_address, cam.visca_port, &zoom_stop())
        .await
        .map_err(err)?;
    auto.manual_zoom_stopped(&cam.slug, &cam.ip_address, cam.visca_port).await;
    Ok(())
}

/// Cómo enfoca la cámara (José, 2026-12-20: el enfoque automático se puso
/// a buscar y perdió el foco). "auto": como viene la cámara. "stable":
/// automático con sensibilidad baja (busca foco solo con cambios grandes).
/// "fixed": manual; enfoca una vez ahora y cada vez que termina el zoom
/// (el del operador o el de la app).
#[tauri::command]
pub async fn set_focus_mode(
    camera_id: String,
    mode: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    let fixed = match mode.as_str() {
        "auto" => {
            send_checked(&cam, &focus_auto()).await?;
            send_checked(&cam, &af_sensitivity(AfSensitivity::Normal)).await?;
            false
        }
        "stable" => {
            send_checked(&cam, &focus_auto()).await?;
            send_checked(&cam, &af_sensitivity(AfSensitivity::Low)).await?;
            false
        }
        "fixed" => {
            send_checked(&cam, &focus_manual()).await?;
            send_checked(&cam, &focus_snap()).await?;
            true
        }
        _ => return Err("Modo de enfoque desconocido.".into()),
    };
    auto.set_fixed_focus(&cam.slug, fixed).await;
    Ok(())
}

/// Enfoca una vez ahora (y deja el enfoque en manual).
#[tauri::command]
pub async fn focus_now(camera_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    send_checked(&cam, &focus_snap()).await
}

#[tauri::command]
pub async fn ptz_home(
    camera_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    take_manual_control(&auto, &cam, "Control manual").await;
    send_checked(&cam, &pan_tilt_home()).await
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
    /// Foto del plano, de la interfaz (JPEG en data URL).
    pub thumbnail: Option<String>,
}

/// Una foto de más de esto no es una miniatura: no se guarda.
const MAX_THUMBNAIL_BYTES: usize = 64 * 1024;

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

    let before = state.db.get_preset(&cam.id, args.preset_number).map_err(err)?;
    // 1. Guardar en la cámara física. Si no lo aceptó, no se anota: el botón
    //    llevaría a otro lado.
    send_checked(&cam, &set_preset(args.preset_number)).await?;
    let aim = aim_of(&cam).await;

    // 2. Persistir metadata local, y la versión para el historial.
    let saved = state
        .db
        .create_preset(CameraPreset {
            id: String::new(),
            camera_id: args.camera_id,
            preset_number: args.preset_number,
            name: args.name,
            description: args.description,
            created_at: chrono::Utc::now(),
            thumbnail: args
                .thumbnail
                .filter(|t| t.starts_with("data:image/") && t.len() <= MAX_THUMBNAIL_BYTES),
            position: None,
        })
        .map_err(err)?;
    if let Err(e) = state.db.add_preset_version(&saved, before.as_ref(), aim) {
        log::warn!("No se anotó la versión de la posición {}: {e:#}", saved.preset_number);
    }
    Ok(saved)
}

/// Adónde apunta la cámara (pan, tilt, zoom), si contesta.
async fn aim_of(cam: &Camera) -> Option<(i32, i32, u16)> {
    let t = Duration::from_millis(900);
    let pt = visca_client::inquire(&cam.ip_address, cam.visca_port, &pan_tilt_inquiry(), t).await.ok()?;
    let (pan, tilt) = parse_pan_tilt_position(&pt)?;
    let z = visca_client::inquire(&cam.ip_address, cam.visca_port, &zoom_inquiry(), t).await.ok()?;
    let zoom = parse_zoom_position(&z)?;
    Some((i32::from(pan), i32::from(tilt), zoom))
}

/// Le cambia el nombre a una posición guardada.
#[tauri::command]
pub fn rename_preset(id: String, name: String, state: State<'_, AppState>) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Ponle un nombre.".into());
    }
    state.db.rename_preset(&id, name).map_err(err)
}

/// Las versiones de una posición (la de ahora primero y hasta 5 de antes).
#[tauri::command]
pub fn list_preset_versions(
    camera_id: String,
    preset_number: u8,
    state: State<'_, AppState>,
) -> Result<Vec<PresetVersion>, String> {
    state.db.preset_versions(&camera_id, preset_number).map_err(err)
}

/// Cuánto se espera a que la cámara llegue a una versión anterior.
const RESTORE_ARRIVE_WITHIN: Duration = Duration::from_secs(10);
/// A cuántas unidades de pan o tilt ya llegó.
const RESTORE_CLOSE: i32 = 4;

/// Vuelve una posición a una versión anterior: lleva la cámara adonde
/// apuntaba esa versión (pan, tilt y zoom), la guarda ahí y le pone su
/// nombre y su foto. La de ahora pasa al historial.
#[tauri::command]
pub async fn restore_preset_version(
    version_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<CameraPreset, String> {
    let v = state
        .db
        .get_preset_version(&version_id)
        .map_err(err)?
        .ok_or_else(|| "Esa versión ya no está.".to_string())?;
    let (Some(pan), Some(tilt), Some(zoom)) = (v.pan, v.tilt, v.zoom) else {
        return Err("Esa versión se guardó sin saber adónde apuntaba la cámara: no se puede volver a ella.".into());
    };
    let cam = find_camera(&state, &v.camera_id)?;
    take_manual_control(&auto, &cam, "Se movió a mano").await;
    let (pan16, tilt16) = (pan as i16, tilt as i16);
    send_checked(&cam, &pan_tilt_absolute(12, 10, pan16, tilt16)).await?;
    send_checked(&cam, &zoom_direct(zoom)).await?;
    // Que llegue antes de guardar: si no, se guardaría a medio camino.
    let start = std::time::Instant::now();
    let mut arrived = false;
    while start.elapsed() < RESTORE_ARRIVE_WITHIN {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Some((p, t, z)) = aim_of(&cam).await {
            if (p - pan).abs() <= RESTORE_CLOSE && (t - tilt).abs() <= RESTORE_CLOSE && z.abs_diff(zoom) <= 0x40 {
                arrived = true;
                break;
            }
        }
    }
    if !arrived {
        return Err("La cámara no llegó a esa posición a tiempo: no se cambió nada. Prueba otra vez.".into());
    }
    let before = state.db.get_preset(&cam.id, v.preset_number).map_err(err)?;
    send_checked(&cam, &set_preset(v.preset_number)).await?;
    let saved = state
        .db
        .create_preset(CameraPreset {
            id: String::new(),
            camera_id: cam.id.clone(),
            preset_number: v.preset_number,
            name: v.name.clone(),
            description: before.as_ref().and_then(|b| b.description.clone()),
            created_at: chrono::Utc::now(),
            thumbnail: v.thumbnail.clone(),
            position: None,
        })
        .map_err(err)?;
    state
        .db
        .add_preset_version(&saved, before.as_ref(), Some((pan, tilt, zoom)))
        .map_err(err)?;
    log::info!("Posición {} vuelta a la versión del {}", v.preset_number, v.saved_at);
    Ok(saved)
}

/// Cambia el orden en que se ven las posiciones de una cámara (solo en la
/// app: en la cámara siguen con su número).
#[tauri::command]
pub fn reorder_presets(
    camera_id: String,
    ids: Vec<String>,
    state: State<AppState>,
) -> Result<Vec<CameraPreset>, String> {
    state.db.reorder_presets(&camera_id, &ids).map_err(err)
}

#[tauri::command]
pub async fn recall_preset_cmd(
    camera_id: String,
    preset: u8,
    gentle: Option<bool>,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    take_manual_control(&auto, &cam, "Se llamó un preset").await;
    // La velocidad es un ajuste de la cámara: va antes de cada posición, la
    // rápida también, o la lenta quedaría puesta.
    let speed = if gentle.unwrap_or(false) { PRESET_SPEED_GENTLE } else { PRESET_SPEED_NORMAL };
    if let Err(e) = visca_client::send(&cam.ip_address, cam.visca_port, &preset_speed(speed)).await {
        log::warn!("{}: no se pudo fijar la velocidad: {:#}", cam.slug, e);
    }
    send_checked(&cam, &recall_preset(preset)).await
}

/// Cómo está una cámara: `ok` si contesta, `no_reply` si no, `no_ptz` si no
/// es de las que se mueven (no habla VISCA).
#[tauri::command]
pub async fn camera_status(camera_id: String, state: State<'_, AppState>) -> Result<String, String> {
    let cam = find_camera(&state, &camera_id)?;
    if !cam.ptz_enabled {
        return Ok("no_ptz".into());
    }
    let r = visca_client::inquire(&cam.ip_address, cam.visca_port, &zoom_inquiry(), Duration::from_millis(900)).await;
    Ok(if r.is_ok() { "ok" } else { "no_reply" }.into())
}

/// Apaga el seguimiento automático propio de la cámara (ver `own_tracking_off`).
#[tauri::command]
pub async fn camera_own_tracking_off(camera_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    send_checked(&cam, &own_tracking_off()).await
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

/// Dónde detecta el detector de esta cámara (tarjeta gráfica o procesador).
#[tauri::command]
pub fn tracker_device(
    camera_id: String,
    tracker: State<TrackerManager>,
) -> Option<crate::tracker::TrackerDevice> {
    tracker.device(&camera_id)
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

/// Sigue a varias personas juntas (`track_ids`): la cámara las encuadra a
/// todas y ajusta el zoom para que quepan. Con un número, es `follow_target`;
/// sin ninguno, suelta.
#[tauri::command]
pub async fn follow_group(
    camera_id: String,
    track_ids: Vec<u32>,
    lost_preset: Option<u8>,
    guide: Option<Guide>,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.follow_group(&cam, &track_ids, lost_preset, guide.unwrap_or_default()).await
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

/// Cuántos segundos sin ver a quien se sigue antes de ir al plano seguro,
/// en esta cámara: vale desde ya y para lo que se siga después.
#[tauri::command]
pub async fn set_follow_lost_after(
    camera_id: String,
    seconds: u64,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.set_lost_after(&cam.slug, seconds).await;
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

// ---------- Cámara fija (opcional) ----------

/// Carga la cámara fija y las calibraciones: al abrir y al cargar una copia.
/// Sin cámara fija (o apagada) el seguimiento queda como siempre.
pub async fn apply_overview(db: &Db, tracker: &TrackerManager, auto: &AutoTracker) {
    if let Ok(cams) = db.list_cameras() {
        for cam in cams {
            let points = db.list_overview_points(Some(&cam.id)).unwrap_or_default();
            auto.set_calibration(&cam.slug, Calibration::fit(&overview::samples_of(&points)).ok()).await;
        }
    }
    match db.get_overview().ok().flatten() {
        Some(o) if o.enabled && !o.source.trim().is_empty() => {
            auto.set_overview_enabled(true).await;
            if let Err(e) = tracker.start_overview(&o).await {
                log::warn!("No se pudo abrir la cámara fija: {:#}", e);
            }
        }
        _ => {
            auto.set_overview_enabled(false).await;
            let _ = tracker.stop(OVERVIEW_SLUG).await;
        }
    }
}

#[tauri::command]
pub fn get_overview(state: State<AppState>) -> Result<Option<OverviewCamera>, String> {
    state.db.get_overview().map_err(err)
}

/// Guarda la cámara fija y la abre (o la cierra si quedó apagada).
#[tauri::command]
pub async fn set_overview(
    overview: OverviewCamera,
    state: State<'_, AppState>,
    tracker: State<'_, TrackerManager>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let mut o = overview;
    o.source = o.source.trim().to_string();
    o.ndi_ip = o.ndi_ip.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if !["ndi", "rtsp", "webcam"].contains(&o.source_kind.as_str()) {
        return Err("Tipo de fuente desconocido.".into());
    }
    if o.enabled && o.source.is_empty() {
        return Err(match o.source_kind.as_str() {
            "ndi" => "Elige la fuente NDI de la cámara fija.".into(),
            "webcam" => "Elige la webcam de la cámara fija.".into(),
            _ => "Escribe la dirección de la cámara fija.".into(),
        });
    }
    if o.source_kind == "webcam" && o.source.parse::<u32>().is_err() {
        return Err("Elige la webcam de la cámara fija.".into());
    }
    state.db.set_overview(&o).map_err(err)?;
    if o.enabled {
        auto.set_overview_enabled(true).await;
        tracker.start_overview(&o).await.map_err(err)
    } else {
        auto.set_overview_enabled(false).await;
        tracker.stop(OVERVIEW_SLUG).await.map_err(err)
    }
}

/// Las webcams conectadas a esta PC.
#[tauri::command]
pub async fn list_webcams(tracker: State<'_, TrackerManager>) -> Result<Vec<crate::tracker::Webcam>, String> {
    tracker.list_webcams().await.map_err(|e| format!("{e:#}"))
}

/// Las fuentes NDI de la red (y de `ip`, si se da).
#[tauri::command]
pub async fn list_ndi_sources(ip: Option<String>, tracker: State<'_, TrackerManager>) -> Result<Vec<String>, String> {
    let ip = ip.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    tracker.list_ndi_sources(ip.as_deref()).await.map_err(|e| format!("{e:#}"))
}

/// La calibración de una PTZ con la cámara fija, para la interfaz.
#[derive(Serialize)]
pub struct OverviewCalibration {
    pub points: Vec<OverviewPoint>,
    pub summary: CalibrationSummary,
}

/// Lee los puntos, vuelve a calcular la calibración y se la pasa al
/// seguimiento.
async fn refit(db: &Db, auto: &AutoTracker, cam: &Camera) -> Result<OverviewCalibration, String> {
    let points = db.list_overview_points(Some(&cam.id)).map_err(err)?;
    let samples = overview::samples_of(&points);
    let k: Vec<(f32, f32)> = points.iter().map(|p| crate::autotrack::frame_per_unit(p.zoom)).collect();
    let summary = overview::summary(&samples, &k);
    auto.set_calibration(&cam.slug, Calibration::fit(&samples).ok()).await;
    Ok(OverviewCalibration { points, summary })
}

#[tauri::command]
pub async fn overview_calibration(
    camera_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<OverviewCalibration, String> {
    let cam = find_camera(&state, &camera_id)?;
    refit(&state.db, &auto, &cam).await
}

/// Guarda un punto de calibración: la PTZ tiene centrada a la persona
/// `overview_id` de la vista general. Pregunta a la cámara dónde está.
#[tauri::command]
pub async fn add_overview_point(
    camera_id: String,
    overview_id: u32,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<OverviewCalibration, String> {
    let cam = find_camera(&state, &camera_id)?;
    let objects = auto
        .overview_objects()
        .await
        .ok_or_else(|| "La cámara fija no está mandando imagen.".to_string())?;
    let person = objects
        .iter()
        .find(|o| o.id == overview_id)
        .ok_or_else(|| "La cámara fija ya no ve a esa persona. Tócala otra vez.".to_string())?;
    let (x, y) = overview::ground(person);
    let reply = visca_client::inquire(&cam.ip_address, cam.visca_port, &pan_tilt_inquiry(), Duration::from_millis(900))
        .await
        .map_err(|_| "La cámara no contesta. Revisa que esté encendida y conectada a la red.".to_string())?;
    let (pan, tilt) = parse_pan_tilt_position(&reply)
        .ok_or_else(|| "La cámara no dijo adónde apunta: puede que su modelo no lo permita.".to_string())?;
    let zoom = match visca_client::inquire(&cam.ip_address, cam.visca_port, &zoom_inquiry(), Duration::from_millis(900)).await {
        Ok(r) => parse_zoom_position(&r),
        Err(_) => None,
    };
    state
        .db
        .add_overview_point(OverviewPoint {
            id: String::new(),
            camera_id: cam.id.clone(),
            x,
            y,
            pan,
            tilt,
            zoom,
            created_at: chrono::Utc::now(),
        })
        .map_err(err)?;
    log::info!("{}: punto de calibración en ({x:.3}, {y:.3}) → pan {pan}, tilt {tilt}", cam.slug);
    refit(&state.db, &auto, &cam).await
}

#[tauri::command]
pub async fn delete_overview_point(
    camera_id: String,
    id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<OverviewCalibration, String> {
    let cam = find_camera(&state, &camera_id)?;
    state.db.delete_overview_point(&id).map_err(err)?;
    refit(&state.db, &auto, &cam).await
}

#[tauri::command]
pub async fn clear_overview_points(
    camera_id: String,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<OverviewCalibration, String> {
    let cam = find_camera(&state, &camera_id)?;
    state.db.clear_overview_points(&cam.id).map_err(err)?;
    refit(&state.db, &auto, &cam).await
}

/// Lleva la PTZ hacia quien se tocó en la vista general y, al llegar, sigue
/// a quien quede al centro del cuadro guía.
#[tauri::command]
pub async fn aim_at_overview(
    camera_id: String,
    overview_id: u32,
    lost_preset: Option<u8>,
    guide: Option<Guide>,
    state: State<'_, AppState>,
    auto: State<'_, AutoTracker>,
) -> Result<(), String> {
    let cam = find_camera(&state, &camera_id)?;
    auto.aim(&cam, overview_id, lost_preset, guide.unwrap_or_default()).await
}

// ---------- Streams ----------

/// Cierra y vuelve a lanzar go2rtc, para cuando se traba el video. Los
/// reproductores se reconectan al oír `streams-restarted`.
#[tauri::command]
pub async fn restart_video(
    app: AppHandle,
    go2rtc: State<'_, Go2rtcManager>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let cams = state.db.list_cameras().map_err(err)?;
    log::info!("Reiniciando el video a pedido del operador");
    go2rtc.restart(&cams).await.map_err(err)?;
    let _ = app.emit("streams-restarted", ());
    Ok(())
}

/// Lo que hizo «Reiniciar detectores y video».
#[derive(Debug, Clone, Serialize)]
pub struct MaintenanceSummary {
    /// Detectores que la app tenía encendidos.
    pub detectors: usize,
    /// Procesos que quedaban sueltos (del detector o del video) y se cerraron.
    pub strays: usize,
    /// Si se borró la caché del detector.
    pub cache_cleared: bool,
}

/// Mantenimiento (José, 2026-12-20: «en la parte de las actualizaciones
/// limpiar caché o limpiar controladores»): suelta todo seguimiento, apaga
/// los detectores, cierra los que hayan quedado sueltos (de una versión
/// anterior, de un cierre de golpe, los dos detectores de la 0.3.5) y el
/// video que haya quedado suelto, borra la caché del detector si se pide
/// (la de fuentes de matplotlib: el próximo arranque tarda ~10 s más) y
/// vuelve a abrir el video. Los detectores se encienden de nuevo desde cada
/// cámara. No toca los controladores de Windows ni la base.
#[tauri::command]
pub async fn reset_detectors(
    clear_cache: bool,
    app: AppHandle,
    tracker: State<'_, TrackerManager>,
    go2rtc: State<'_, Go2rtcManager>,
    auto: State<'_, AutoTracker>,
    state: State<'_, AppState>,
) -> Result<MaintenanceSummary, String> {
    log::info!("Mantenimiento: reiniciar detectores y video (caché: {clear_cache})");
    auto.release_all().await;
    let detectors = tracker.running_count();
    tracker.stop_all().await;
    let mut strays = tracker.kill_strays().await;
    go2rtc.stop();
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        let exe = dir.join(if cfg!(windows) { "go2rtc.exe" } else { "go2rtc" });
        let exe = exe.to_string_lossy().into_owned();
        strays += tauri::async_runtime::spawn_blocking(move || crate::tracker::kill_started_from(&exe))
            .await
            .unwrap_or(0);
    }
    let mut cache_cleared = false;
    if clear_cache {
        let cache = state.app_data.join("matplotlib");
        cache_cleared = !cache.exists() || std::fs::remove_dir_all(&cache).is_ok();
    }
    let cams = state.db.list_cameras().map_err(err)?;
    go2rtc.restart(&cams).await.map_err(err)?;
    let _ = app.emit("streams-restarted", ());
    log::info!("Mantenimiento listo: {detectors} detectores, {strays} sueltos cerrados");
    Ok(MaintenanceSummary { detectors, strays, cache_cleared })
}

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

/// Borra todo el historial. Devuelve cuántas filas había.
#[tauri::command]
pub fn clear_events(state: State<AppState>) -> Result<usize, String> {
    state.db.clear_events().map_err(err)
}

// ---------- Copia de seguridad ----------

/// Guarda cámaras, posiciones y `settings` (los de la interfaz) en un archivo
/// que elige el operador. Devuelve dónde quedó, o nada si canceló.
#[tauri::command]
pub async fn export_backup(
    with_passwords: bool,
    settings: serde_json::Value,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let backup = state.db.export_backup(with_passwords, settings).map_err(err)?;
    let name = format!("El Calvario Studio {}.json", chrono::Local::now().format("%Y-%m-%d"));
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Guardar copia de seguridad")
        .set_file_name(name)
        .add_filter("Copia de El Calvario Studio", &["json"])
        .save_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(path) = rx.await.map_err(err)? else { return Ok(None) };
    let path = path.into_path().map_err(err)?;
    let json = serde_json::to_string_pretty(&backup).map_err(err)?;
    std::fs::write(&path, json).map_err(|e| format!("No se pudo guardar: {}", e))?;
    log::info!("Copia de seguridad guardada en {:?}", path);
    Ok(Some(path.display().to_string()))
}

#[derive(Serialize)]
pub struct ImportResult {
    pub summary: ImportSummary,
    pub settings: serde_json::Value,
}

/// Carga una copia que elige el operador. Nada si canceló.
#[tauri::command]
pub async fn import_backup(
    app: AppHandle,
    state: State<'_, AppState>,
    go2rtc: State<'_, Go2rtcManager>,
    tracker: State<'_, TrackerManager>,
    auto: State<'_, AutoTracker>,
) -> Result<Option<ImportResult>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Cargar copia de seguridad")
        .add_filter("Copia de El Calvario Studio", &["json"])
        .pick_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(path) = rx.await.map_err(err)? else { return Ok(None) };
    let path = path.into_path().map_err(err)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("No se pudo leer el archivo: {}", e))?;
    let backup: Backup = serde_json::from_str(&text)
        .map_err(|_| "Este archivo no es una copia de El Calvario Studio.".to_string())?;
    let summary = state.db.import_backup(&backup).map_err(err)?;
    log::info!(
        "Copia cargada: {} cámaras nuevas, {} actualizadas, {} posiciones",
        summary.cameras_added, summary.cameras_updated, summary.presets
    );
    let cams = state.db.list_cameras().map_err(err)?;
    if let Err(e) = go2rtc.reload(&cams).await {
        log::warn!("No se pudo recargar el video tras la copia: {:#}", e);
    }
    apply_overview(&state.db, &tracker, &auto).await;
    Ok(Some(ImportResult { summary, settings: backup.settings }))
}

// ---------- Discovery ----------

#[tauri::command]
pub async fn discover_cameras() -> Result<Vec<DiscoveredCamera>, String> {
    discovery::discover().await.map_err(err)
}

// ---------- Actualizaciones ----------

/// La última versión publicada, comparada con esta.
#[tauri::command]
pub async fn check_update(app: AppHandle, updater: State<'_, Updater>) -> Result<UpdateInfo, String> {
    updater.check(&app).await.map_err(|e| format!("{e:#}"))
}

/// En qué va la actualización (buscar, bajar, lista para reiniciar).
#[tauri::command]
pub fn update_status(updater: State<'_, Updater>) -> UpdateStatus {
    updater.status()
}

/// Empieza a bajar la última versión en segundo plano; la app sigue
/// funcionando. El progreso sale en `update-status`.
#[tauri::command]
pub fn download_update(app: AppHandle, updater: State<'_, Updater>) {
    updater.start_download(&app);
}

/// Instala la versión ya bajada, con un punto de restauración antes (con
/// `settings`, los ajustes de la interfaz). Solo cuando el operador lo
/// pide: en Windows la app se cierra para instalar y se vuelve a abrir
/// sola; si vuelve, falló.
#[tauri::command]
pub async fn apply_update(
    settings: serde_json::Value,
    app: AppHandle,
    state: State<'_, AppState>,
    updater: State<'_, Updater>,
) -> Result<(), String> {
    updater
        .apply(&app, &state.db, &state.app_data, settings)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Lo que pasó al abrir (actualización, restauración), una sola vez.
#[tauri::command]
pub fn startup_notice(state: State<'_, AppState>) -> Option<StartupNotice> {
    state.notice.lock().take()
}

#[tauri::command]
pub fn list_restore_points(state: State<'_, AppState>) -> Vec<RestorePoint> {
    update::list_restore_points(&state.app_data)
}

/// Vuelve la base a un punto de restauración: reinicia la app y lo aplica
/// al abrir, antes de abrir la base.
#[tauri::command]
pub fn restore_point(name: String, app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    update::request_restore(&state.app_data, &name).map_err(|e| format!("{e:#}"))?;
    log::info!("Se volverá al punto de restauración {name} al reiniciar");
    crate::stop_sidecars(&app);
    app.restart()
}
