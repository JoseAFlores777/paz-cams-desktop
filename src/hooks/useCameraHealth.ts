import { useEffect, useState } from "react";
import { api, type CameraHealth } from "../lib/api";
import type { Camera } from "../types";

/** Cada cuánto se pregunta a la cámara si está. */
const EVERY_MS = 15_000;
/** Tras una pregunta sin respuesta se vuelve a preguntar enseguida: un solo
 *  paquete perdido no debe pintar la cámara como desconectada. */
const RETRY_MS = 2_000;

/**
 * Si la cámara contesta a las órdenes de mover. `null` mientras no se sabe.
 * Solo se marca `no_reply` tras dos preguntas seguidas sin respuesta.
 */
export function useCameraHealth(camera: Pick<Camera, "id" | "ptz_enabled"> | null | undefined) {
  const [health, setHealth] = useState<CameraHealth | null>(null);
  const id = camera?.id;
  const ptz = camera?.ptz_enabled ?? false;

  useEffect(() => {
    setHealth(null);
    if (!id) return;
    if (!ptz) {
      setHealth("no_ptz");
      return;
    }
    let cancelled = false;
    let misses = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const check = async () => {
      let next = EVERY_MS;
      try {
        const h = await api.cameraStatus(id);
        if (cancelled) return;
        if (h === "no_reply") {
          misses++;
          if (misses >= 2) setHealth("no_reply");
          else next = RETRY_MS;
        } else {
          misses = 0;
          setHealth(h);
        }
      } catch (e) {
        // La cámara se borró o la base falló: no se sabe.
        console.error(e);
        if (!cancelled) setHealth(null);
      }
      if (!cancelled) timer = setTimeout(check, next);
    };
    check();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [id, ptz]);

  return health;
}
