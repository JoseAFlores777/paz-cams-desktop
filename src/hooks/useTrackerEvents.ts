import { useEffect, useState } from "react";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import type { FollowState, TrackObject, TrackerMessage } from "../types";

/** Suscribe a todos los eventos del tracker en Rust */
export function useTrackerEvents(
  onEvent: (msg: TrackerMessage) => void,
): void {
  useEffect(() => {
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    listen<TrackerMessage>("tracker-event", (event) => onEvent(event.payload))
      .then((fn) => {
        // Si la página ya se cerró antes de suscribirse, se suelta enseguida.
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(console.error);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [onEvent]);
}

/**
 * Lo que ve el detector en esta cámara (~15 veces por segundo). Se vacía si
 * el detector se detiene o deja de mandar cuadros, para no dejar cajas
 * congeladas sobre el video.
 */
export function useTracks(slug: string): TrackObject[] {
  const [objects, setObjects] = useState<TrackObject[]>([]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    let stale: ReturnType<typeof setTimeout> | undefined;

    listen<TrackerMessage>("tracker-event", (event) => {
      const msg = event.payload;
      if (msg.camera_slug !== slug) return;
      if (msg.type === "tracks") {
        setObjects(msg.objects);
        if (stale) clearTimeout(stale);
        stale = setTimeout(() => setObjects([]), 1500);
      } else if (msg.type === "stopped") {
        if (stale) clearTimeout(stale);
        setObjects([]);
      }
    })
      .then((fn) => (cancelled ? fn() : (unlisten = fn)))
      .catch(console.error);

    return () => {
      cancelled = true;
      unlisten?.();
      if (stale) clearTimeout(stale);
      setObjects([]);
    };
  }, [slug]);

  return objects;
}

/** A quién sigue la cámara, si a alguien. */
export function useFollowState(
  cameraId: string | undefined,
  slug: string | undefined,
): FollowState | null {
  const [state, setState] = useState<FollowState | null>(null);

  useEffect(() => {
    if (!cameraId || !slug) return;
    let cancelled = false;
    let gotEvent = false;
    let unlisten: UnlistenFn | undefined;

    listen<FollowState>("follow-state", (event) => {
      if (event.payload.camera_slug !== slug) return;
      gotEvent = true;
      setState(event.payload);
    })
      .then((fn) => (cancelled ? fn() : (unlisten = fn)))
      .catch(console.error);
    // Si llegó un evento antes que la respuesta, el evento es más nuevo.
    api
      .getFollowState(cameraId)
      .then((s) => !cancelled && !gotEvent && setState(s))
      .catch(console.error);

    return () => {
      cancelled = true;
      unlisten?.();
      setState(null);
    };
  }, [cameraId, slug]);

  return state;
}
