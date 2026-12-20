import { invoke } from "@tauri-apps/api/core";
import type { FocusMode } from "./settings";
import type {
  Camera,
  CameraPreset,
  DetectionEvent,
  DiscoveredCamera,
  FollowGuide,
  FollowState,
  ImportResult,
  OverviewCamera,
  OverviewCalibration,
  PtzDirection,
  RestorePoint,
  StartupNotice,
  UpdateInfo,
  UpdateStatus,
  PresetVersion,
  MaintenanceSummary,
  Webcam,
} from "../types";

/** Cómo está una cámara: contesta, no contesta o no se mueve. */
export type CameraHealth = "ok" | "no_reply" | "no_ptz";

export const api = {
  // Cameras
  listCameras: () => invoke<Camera[]>("list_cameras"),
  getCamera: (id: string) => invoke<Camera | null>("get_camera", { id }),
  createCamera: (camera: Camera) => invoke<Camera>("create_camera", { camera }),
  updateCamera: (camera: Camera) => invoke<void>("update_camera", { camera }),
  deleteCamera: (id: string) => invoke<void>("delete_camera", { id }),

  // PTZ
  ptzMove: (
    camera_id: string,
    direction: PtzDirection,
    pan_speed = 12,
    tilt_speed = 12,
  ) =>
    invoke<void>("ptz_move", {
      args: { camera_id, direction, pan_speed, tilt_speed },
    }),
  ptzStop: (camera_id: string) =>
    invoke<void>("ptz_stop", { cameraId: camera_id }),
  /** `gentle`: despacio (modo Suave). */
  ptzZoomIn: (camera_id: string, gentle = false) =>
    invoke<void>("ptz_zoom_in", { cameraId: camera_id, gentle }),
  ptzZoomOut: (camera_id: string, gentle = false) =>
    invoke<void>("ptz_zoom_out", { cameraId: camera_id, gentle }),
  ptzZoomStop: (camera_id: string) =>
    invoke<void>("ptz_zoom_stop", { cameraId: camera_id }),
  ptzHome: (camera_id: string) =>
    invoke<void>("ptz_home", { cameraId: camera_id }),

  // Presets
  listPresets: (camera_id: string) =>
    invoke<CameraPreset[]>("list_presets", { cameraId: camera_id }),
  savePreset: (
    camera_id: string,
    preset_number: number,
    name: string,
    thumbnail?: string | null,
  ) =>
    invoke<CameraPreset>("save_preset", {
      args: { camera_id, preset_number, name, description: null, thumbnail: thumbnail ?? null },
    }),
  /** `gentle`: llega despacio, para cuando la cámara está al aire. */
  recallPreset: (camera_id: string, preset: number, gentle = false) =>
    invoke<void>("recall_preset_cmd", { cameraId: camera_id, preset, gentle }),
  deletePreset: (id: string) => invoke<void>("delete_preset", { id }),
  renamePreset: (id: string, name: string) => invoke<void>("rename_preset", { id, name }),
  /** Las versiones de una posición: la de ahora primero y hasta 5 de antes. */
  listPresetVersions: (camera_id: string, preset_number: number) =>
    invoke<PresetVersion[]>("list_preset_versions", { cameraId: camera_id, presetNumber: preset_number }),
  /** Lleva la cámara adonde apuntaba esa versión y la guarda ahí. */
  restorePresetVersion: (version_id: string) =>
    invoke<CameraPreset>("restore_preset_version", { versionId: version_id }),
  /** Ordena las posiciones como `ids` (solo en la app). Devuelve la lista. */
  reorderPresets: (camera_id: string, ids: string[]) =>
    invoke<CameraPreset[]>("reorder_presets", { cameraId: camera_id, ids }),

  // Estado de la cámara
  cameraStatus: (camera_id: string) =>
    invoke<CameraHealth>("camera_status", { cameraId: camera_id }),
  cameraOwnTrackingOff: (camera_id: string) =>
    invoke<void>("camera_own_tracking_off", { cameraId: camera_id }),

  // Tracker
  startTracker: (camera_id: string) =>
    invoke<void>("start_tracker", { cameraId: camera_id }),
  stopTracker: (camera_id: string) =>
    invoke<void>("stop_tracker", { cameraId: camera_id }),
  isTrackerRunning: (camera_id: string) =>
    invoke<boolean>("is_tracker_running", { cameraId: camera_id }),
  trackerDevice: (camera_id: string) =>
    invoke<{ device: string | null; gpu: string | null } | null>("tracker_device", { cameraId: camera_id }),

  // Seguir con un clic
  followTarget: (
    camera_id: string,
    track_id: number,
    lost_preset: number | null,
    guide: FollowGuide,
  ) =>
    invoke<void>("follow_target", {
      cameraId: camera_id,
      trackId: track_id,
      lostPreset: lost_preset,
      guide,
    }),
  followGroup: (
    camera_id: string,
    track_ids: number[],
    lost_preset: number | null,
    guide: FollowGuide,
  ) =>
    invoke<void>("follow_group", {
      cameraId: camera_id,
      trackIds: track_ids,
      lostPreset: lost_preset,
      guide,
    }),
  setFollowGuide: (camera_id: string, guide: FollowGuide) =>
    invoke<void>("set_follow_guide", { cameraId: camera_id, guide }),
  setFollowLostPreset: (camera_id: string, lost_preset: number | null) =>
    invoke<void>("set_follow_lost_preset", { cameraId: camera_id, lostPreset: lost_preset }),
  setFollowLostAfter: (camera_id: string, seconds: number) =>
    invoke<void>("set_follow_lost_after", { cameraId: camera_id, seconds }),
  /** "auto", "stable" (busca foco menos) o "fixed" (manual, enfoca al terminar el zoom). */
  setFocusMode: (camera_id: string, mode: FocusMode) =>
    invoke<void>("set_focus_mode", { cameraId: camera_id, mode }),
  focusNow: (camera_id: string) => invoke<void>("focus_now", { cameraId: camera_id }),
  releaseTarget: (camera_id: string) =>
    invoke<void>("release_target", { cameraId: camera_id }),
  getFollowState: (camera_id: string) =>
    invoke<FollowState>("get_follow_state", { cameraId: camera_id }),

  // Cámara fija (opcional)
  getOverview: () => invoke<OverviewCamera | null>("get_overview"),
  setOverview: (overview: OverviewCamera) =>
    invoke<void>("set_overview", { overview }),
  listNdiSources: (ip: string | null) =>
    invoke<string[]>("list_ndi_sources", { ip }),
  listWebcams: () => invoke<Webcam[]>("list_webcams"),
  overviewCalibration: (camera_id: string) =>
    invoke<OverviewCalibration>("overview_calibration", { cameraId: camera_id }),
  addOverviewPoint: (camera_id: string, overview_id: number) =>
    invoke<OverviewCalibration>("add_overview_point", {
      cameraId: camera_id,
      overviewId: overview_id,
    }),
  deleteOverviewPoint: (camera_id: string, id: string) =>
    invoke<OverviewCalibration>("delete_overview_point", { cameraId: camera_id, id }),
  clearOverviewPoints: (camera_id: string) =>
    invoke<OverviewCalibration>("clear_overview_points", { cameraId: camera_id }),
  aimAtOverview: (
    camera_id: string,
    overview_id: number,
    lost_preset: number | null,
    guide: FollowGuide,
  ) =>
    invoke<void>("aim_at_overview", {
      cameraId: camera_id,
      overviewId: overview_id,
      lostPreset: lost_preset,
      guide,
    }),

  // Events
  listEvents: (
    cameraSlug?: string,
    label?: string,
    limit = 100,
  ) =>
    invoke<DetectionEvent[]>("list_events", {
      cameraSlug: cameraSlug ?? null,
      label: label ?? null,
      limit,
    }),
  /** Borra todo el historial; devuelve cuántas filas había. */
  clearEvents: () => invoke<number>("clear_events"),

  // Copia de seguridad (abren el diálogo de archivos; null si se canceló)
  exportBackup: (with_passwords: boolean, settings: Record<string, string>) =>
    invoke<string | null>("export_backup", { withPasswords: with_passwords, settings }),
  importBackup: () => invoke<ImportResult | null>("import_backup"),

  // Streams
  reloadStreams: () => invoke<void>("reload_streams"),
  /** Cierra y vuelve a abrir el servidor de video (evento `streams-restarted`). */
  restartVideo: () => invoke<void>("restart_video"),
  webrtcOffer: (slug: string, sdp: string) =>
    invoke<string>("webrtc_offer", { slug, sdp }),

  // Discovery
  discoverCameras: () => invoke<DiscoveredCamera[]>("discover_cameras"),

  // Actualizaciones
  checkUpdate: () => invoke<UpdateInfo>("check_update"),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  /** Apaga los detectores, cierra los que quedaron sueltos, (opcional) borra
   *  la caché del detector y vuelve a abrir el video. */
  resetDetectors: (clearCache: boolean) => invoke<MaintenanceSummary>("reset_detectors", { clearCache }),
  /** Empieza a bajar la versión nueva en segundo plano (vuelve enseguida). */
  downloadUpdate: () => invoke<void>("download_update"),
  /** Instala la versión ya bajada, con un punto de restauración con
   *  `settings`: en Windows la app se cierra y vuelve a abrir. */
  applyUpdate: (settings: Record<string, string>) => invoke<void>("apply_update", { settings }),
  startupNotice: () => invoke<StartupNotice | null>("startup_notice"),
  listRestorePoints: () => invoke<RestorePoint[]>("list_restore_points"),
  /** Reinicia la app y vuelve la base a ese punto. */
  restorePoint: (name: string) => invoke<void>("restore_point", { name }),
};
