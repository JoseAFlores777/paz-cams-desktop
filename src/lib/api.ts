import { invoke } from "@tauri-apps/api/core";
import type {
  Camera,
  CameraPreset,
  DetectionEvent,
  DiscoveredCamera,
  FollowGuide,
  FollowState,
  PtzDirection,
} from "../types";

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
  ptzZoomIn: (camera_id: string) =>
    invoke<void>("ptz_zoom_in", { cameraId: camera_id }),
  ptzZoomOut: (camera_id: string) =>
    invoke<void>("ptz_zoom_out", { cameraId: camera_id }),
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
    description?: string,
  ) =>
    invoke<CameraPreset>("save_preset", {
      args: { camera_id, preset_number, name, description },
    }),
  recallPreset: (camera_id: string, preset: number) =>
    invoke<void>("recall_preset_cmd", { cameraId: camera_id, preset }),
  deletePreset: (id: string) => invoke<void>("delete_preset", { id }),

  // Tracker
  startTracker: (camera_id: string) =>
    invoke<void>("start_tracker", { cameraId: camera_id }),
  stopTracker: (camera_id: string) =>
    invoke<void>("stop_tracker", { cameraId: camera_id }),
  isTrackerRunning: (camera_id: string) =>
    invoke<boolean>("is_tracker_running", { cameraId: camera_id }),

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
  setFollowGuide: (camera_id: string, guide: FollowGuide) =>
    invoke<void>("set_follow_guide", { cameraId: camera_id, guide }),
  setFollowLostPreset: (camera_id: string, lost_preset: number | null) =>
    invoke<void>("set_follow_lost_preset", { cameraId: camera_id, lostPreset: lost_preset }),
  releaseTarget: (camera_id: string) =>
    invoke<void>("release_target", { cameraId: camera_id }),
  getFollowState: (camera_id: string) =>
    invoke<FollowState>("get_follow_state", { cameraId: camera_id }),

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

  // Streams
  reloadStreams: () => invoke<void>("reload_streams"),
  webrtcOffer: (slug: string, sdp: string) =>
    invoke<string>("webrtc_offer", { slug, sdp }),

  // Discovery
  discoverCameras: () => invoke<DiscoveredCamera[]>("discover_cameras"),
};
