import { Link } from "react-router-dom";
import type { Camera } from "../types";
import { useFollowState } from "../hooks/useTrackerEvents";
import { WebRtcPlayer } from "./WebRtcPlayer";

interface Props {
  camera: Camera;
}

/** Una cámara en la grilla. Marca si está siguiendo a alguien: se mueve
 *  sola aunque nadie tenga abierta su página. */
export function CameraTile({ camera }: Props) {
  const follow = useFollowState(camera.id, camera.slug);
  const state = follow?.state ?? "idle";

  return (
    <Link
      to={`/cameras/${camera.id}`}
      className={`tile${state !== "idle" ? " tile--following" : ""}`}
      aria-label={`Abrir ${camera.name}`}
    >
      <div className="tile__video">
        <WebRtcPlayer slug={camera.slug} />
      </div>
      {state === "following" && <span className="tile__badge">Siguiendo</span>}
      {state === "searching" && (
        <span className="tile__badge tile__badge--searching">Buscando…</span>
      )}
      <span className="tile__label">{camera.name}</span>
    </Link>
  );
}
