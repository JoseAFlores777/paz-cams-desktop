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

/**
 * Lo último de la cámara fija: su foto (cada medio segundo), si el detector
 * está corriendo y su último error. La foto se borra si deja de llegar.
 */
export function useOverviewFeed(slug: string): {
  jpeg: string | null;
  running: boolean;
  error: string | null;
} {
  const [jpeg, setJpeg] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    let stale: ReturnType<typeof setTimeout> | undefined;

    listen<TrackerMessage>("tracker-event", (event) => {
      const msg = event.payload;
      if (msg.camera_slug !== slug) return;
      if (msg.type === "snapshot") {
        setJpeg(msg.jpeg);
        setRunning(true);
        setError(null);
        if (stale) clearTimeout(stale);
        stale = setTimeout(() => setJpeg(null), 4000);
      } else if (msg.type === "started") {
        setRunning(true);
        setError(null);
      } else if (msg.type === "error") {
        setError(msg.message);
      } else if (msg.type === "stopped") {
        setRunning(false);
        setJpeg(null);
      }
    })
      .then((fn) => (cancelled ? fn() : (unlisten = fn)))
      .catch(console.error);

    return () => {
      cancelled = true;
      unlisten?.();
      if (stale) clearTimeout(stale);
    };
  }, [slug]);

  return { jpeg, running, error };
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
