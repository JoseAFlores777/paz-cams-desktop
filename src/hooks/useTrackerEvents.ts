import { useEffect, useState } from "react";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import type { TrackerMessage } from "../types";

/** Suscribe a todos los eventos del tracker en Rust */
export function useTrackerEvents(
  onEvent: (msg: TrackerMessage) => void,
): void {
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    listen<TrackerMessage>("tracker-event", (event) => onEvent(event.payload))
      .then((fn) => {
        unlisten = fn;
      })
      .catch(console.error);
    return () => unlisten?.();
  }, [onEvent]);
}

/**
 * Estado más reciente por cámara: detección activa + offset si está tracking.
 * Útil para CameraTile.
 */
export function useCameraTrackerState(slug: string) {
  const [activeDetection, setActiveDetection] = useState<{
    label: string;
    score: number;
    bbox: [number, number, number, number];
  } | null>(null);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let clearTimer: ReturnType<typeof setTimeout> | undefined;

    listen<TrackerMessage>("tracker-event", (event) => {
      const msg = event.payload;
      if (msg.camera_slug !== slug) return;
      if (msg.type === "detection") {
        setActiveDetection({
          label: msg.label,
          score: msg.score,
          bbox: [msg.x, msg.y, msg.w, msg.h],
        });
        if (clearTimer) clearTimeout(clearTimer);
        clearTimer = setTimeout(() => setActiveDetection(null), 8000);
      } else if (msg.type === "stopped") {
        setActiveDetection(null);
      }
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(console.error);

    return () => {
      unlisten?.();
      if (clearTimer) clearTimeout(clearTimer);
    };
  }, [slug]);

  return activeDetection;
}
