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
  created_at: string;
}

/** Lo que dejó una copia de seguridad cargada (`import_backup`). */
export interface ImportResult {
  summary: {
    cameras_added: number;
    cameras_updated: number;
    presets: number;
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
  | { type: "started"; camera_slug: string; device?: string | null }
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
  | { type: "stopped"; camera_slug: string };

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
  state: "following" | "searching" | "waiting" | "idle";
  target_id: number | null;
  /** Por qué se dejó de seguir, cuando `state` es "idle". */
  reason: string | null;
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

/** Progreso de la descarga (evento "update-progress"). */
export interface UpdateProgress {
  downloaded: number;
  total: number | null;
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
