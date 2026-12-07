import { Link } from "react-router-dom";
import type { Camera } from "../types";
import { useCameraHealth } from "../hooks/useCameraHealth";
import { useFollowState } from "../hooks/useTrackerEvents";
import { WebRtcPlayer, type VideoStatus } from "./WebRtcPlayer";

interface Props {
  camera: Camera;
  /** Avisa si llega o no el video de esta cámara. */
  onVideoStatus?: (slug: string, status: VideoStatus) => void;
}

/** Una cámara en la grilla. Marca si está siguiendo a alguien (se mueve
 *  sola aunque nadie tenga abierta su página) y si no contesta. */
export function CameraTile({ camera, onVideoStatus }: Props) {
  const follow = useFollowState(camera.id, camera.slug);
  const health = useCameraHealth(camera);
  const state = follow?.state ?? "idle";

  return (
    <Link
      to={`/cameras/${camera.id}`}
      className={`tile${state !== "idle" ? " tile--following" : ""}`}
      aria-label={`Abrir ${camera.name}`}
    >
      <div className="tile__video">
        <WebRtcPlayer slug={camera.slug} onStatus={(s) => onVideoStatus?.(camera.slug, s)} />
      </div>
      {state === "following" && <span className="tile__badge">Siguiendo</span>}
      {state === "searching" && (
        <span className="tile__badge tile__badge--searching">Buscando…</span>
      )}
      {state === "waiting" && (
        <span className="tile__badge tile__badge--waiting">Esperando…</span>
      )}
      {health === "no_reply" && (
        <span
          className="tile__health"
          title="No contesta a las órdenes de mover. Revisa que esté encendida y conectada a la red."
        >
          No contesta
        </span>
      )}
      <span className="tile__label">{camera.name}</span>
    </Link>
  );
}
