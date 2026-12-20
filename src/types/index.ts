// Estos tipos espejan exactamente los structs de Rust en src-tauri/src/

export type PtzDirection =
  | "up"
  | "down"
  | "left"
  | "right"
  | "up_left"
  | "up_right"
  | "down_left"
  | "down_right";

export interface Camera {
  id: string;
  slug: string;
  name: string;
  location: string;
  ip_address: string;
  rtsp_port: number;
  visca_port: number;
  rtsp_path: string;
  rtsp_user: string | null;
  rtsp_password: string | null;
  ptz_enabled: boolean;
  /** Ya no se usa: seguir a alguien se elige con un clic en el video. Se
   *  conserva porque la columna sigue en la base. */
  tracking_enabled: boolean;
  active: boolean;
  created_at: string;
}

export interface CameraPreset {
  id: string;
  camera_id: string;
  preset_number: number;
  name: string;
  description: string | null;
  /** Foto pequeña (data URL JPEG) de cómo se veía al guardarla. */
  thumbnail?: string | null;
  /** Su lugar en la lista como la ordenó el operador; null sin ordenar. */
  position?: number | null;
  created_at: string;
}

/** Una versión guardada de una posición: la de ahora y hasta 5 de antes. */
export interface PresetVersion {
  id: string;
  camera_id: string;
  preset_number: number;
  name: string;
  thumbnail: string | null;
  /** Adónde apuntaba; sin esto no se puede volver a ella. */
  pan: number | null;
  tilt: number | null;
  zoom: number | null;
  saved_at: string;
}

/** Lo que dejó una copia de seguridad cargada (`import_backup`). */
export interface ImportResult {
  summary: {
    cameras_added: number;
    cameras_updated: number;
    presets: number;
    overview_points?: number;
    /** Identificador de la cámara en la copia → el que tiene aquí. */
    camera_ids: Record<string, string>;
  };
  /** Los ajustes de la interfaz que se guardaron con la copia. */
  settings: Record<string, string> | null;
}

export interface DetectionEvent {
  id: string;
  camera_slug: string;
  label: string;
  start_time: string;
  end_time: string | null;
  top_score: number;
  bbox_x: number;
  bbox_y: number;
  bbox_w: number;
  bbox_h: number;
  snapshot_path: string | null;
  clip_path: string | null;
}

export interface DiscoveredCamera {
  ip: string;
  xaddrs: string;
  hardware: string | null;
  name: string | null;
  location: string | null;
}

/** Una persona u objeto que ve el detector, con su número fijo entre
 *  cuadros. La caja va normalizada (0..1) respecto al cuadro. */
export interface TrackObject {
  id: number;
  label: string;
  score: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

export type TrackerMessage =
  | { type: "started"; camera_slug: string; device?: string | null; gpu?: string | null }
  | { type: "tracks"; camera_slug: string; objects: TrackObject[] }
  | {
      type: "detection";
      camera_slug: string;
      label: string;
      score: number;
      x: number;
      y: number;
      w: number;
      h: number;
    }
  | { type: "error"; camera_slug: string; message: string }
  | { type: "stopped"; camera_slug: string }
  /** Foto chica del cuadro (JPEG en data URL): solo la cámara fija. */
  | { type: "snapshot"; camera_slug: string; jpeg: string };

/** Seguimiento de una persona elegida con un clic (evento "follow-state"). */
/** Cuadro guía del seguimiento, en fracciones del cuadro (0 a 1): mientras
 *  el punto que se sigue esté dentro, la cámara no se mueve. */
export interface FollowGuide {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface FollowState {
  camera_slug: string;
  /** "waiting": se perdió de vista y se la espera para reconocerla por la
   *  ropa (la cámara no se mueve hasta entonces; `target_id` es null). */
  state: "following" | "searching" | "waiting" | "aiming" | "idle";
  target_id: number | null;
  /** Por qué se dejó de seguir, cuando `state` es "idle". */
  reason: string | null;
  /** Si la cámara va adonde la ve la cámara fija. */
  guided?: boolean;
  /** Su número en la cámara fija, si se sabe. */
  overview_id?: number | null;
  /** Siguiendo a un grupo: los números de quienes lo forman (si no, vacío). */
  group?: number[];
}

/** El identificador de la cámara fija en los mensajes del detector. */
export const OVERVIEW_SLUG = "vista-general";

/** La cámara fija (opcional), que ve todo el lugar. */
export interface OverviewCamera {
  source_kind: "ndi" | "rtsp" | "webcam";
  /** Nombre de la fuente NDI, dirección RTSP completa o número de la webcam ("0", "1"…). */
  source: string;
  /** Con NDI: IP donde buscar la fuente, además de la red. */
  ndi_ip: string | null;
  enabled: boolean;
}

/** Una webcam conectada a la PC (la cámara fija puede ser una). */
export interface Webcam {
  index: number;
  width: number;
  height: number;
}

/** Un punto de la calibración de una cámara con la cámara fija. */
export interface OverviewPoint {
  id: string;
  camera_id: string;
  x: number;
  y: number;
  pan: number;
  tilt: number;
  zoom: number | null;
  created_at: string;
}

export interface CalibrationSummary {
  points: number;
  ready: boolean;
  problem: string | null;
  /** Cuánto se equivoca en cada punto si se calcula sin él (fracción del
   *  cuadro); null si sin él no alcanza. */
  errors: (number | null)[];
}

export interface OverviewCalibration {
  points: OverviewPoint[];
  summary: CalibrationSummary;
}

/** La última versión publicada, comparada con esta (`check_update`). */
export interface UpdateInfo {
  current: string;
  latest: string;
  available: boolean;
  can_install: boolean;
  /** Por qué no se puede instalar desde la app, si hay versión nueva. */
  why_not: string | null;
  notes: string | null;
  published_at: string | null;
}

/** Lo que hizo «Reiniciar detectores y video». */
export interface MaintenanceSummary {
  detectors: number;
  strays: number;
  cache_cleared: boolean;
}

/** En qué va la actualización (evento "update-status" y `update_status`). */
export interface UpdateStatus {
  /** "ready": ya bajada, espera a que se toque reiniciar. */
  phase: "idle" | "checking" | "downloading" | "ready" | "installing" | "error";
  info: UpdateInfo | null;
  downloaded: number;
  total: number | null;
  /** La versión ya bajada. */
  ready: string | null;
  error: string | null;
}

/** Una copia de la base guardada en `respaldos/`. */
export interface RestorePoint {
  name: string;
  kind: "update" | "migration" | "restore" | "other";
  /** "AAAA-MM-DD HH:MM", hora local. */
  created: string;
}

/** Qué pasó al abrir la app (una sola vez). */
export interface StartupNotice {
  update: { ok: boolean; from: string; to: string; restore_point: string } | null;
  restored: string | null;
}
