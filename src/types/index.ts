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
  created_at: string;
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

export type TrackerMessage =
  | { type: "started"; camera_slug: string }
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
  | { type: "track_offset"; camera_slug: string; dx: number; dy: number }
  | { type: "error"; camera_slug: string; message: string }
  | { type: "stopped"; camera_slug: string };
