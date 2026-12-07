import { useNavigate } from "react-router-dom";
import type { Camera } from "../types";
import { useCameraTrackerState } from "../hooks/useTrackerEvents";
import { WebRtcPlayer } from "./WebRtcPlayer";

interface Props {
  camera: Camera;
}

const labelEs: Record<string, string> = {
  person: "PERSONA",
  car: "AUTO",
  motorcycle: "MOTO",
  bicycle: "BICI",
  dog: "PERRO",
  cat: "GATO",
  backpack: "MOCHILA",
  handbag: "BOLSO",
};

export function CameraTile({ camera }: Props) {
  const navigate = useNavigate();
  const detection = useCameraTrackerState(camera.slug);

  return (
    <div
      className={`tile ${detection ? "tile--alert" : ""}`}
      onClick={() => navigate(`/cameras/${camera.id}`)}
    >
      <div className="tile__video">
        <WebRtcPlayer slug={camera.slug} />

        {/* Overlay bbox sobre el video cuando hay detección */}
        {detection && (
          <div className="tile__bbox">
            <div
              className="tile__bbox-rect"
              style={{
                left: `${detection.bbox[0] * 100}%`,
                top: `${detection.bbox[1] * 100}%`,
                width: `${detection.bbox[2] * 100}%`,
                height: `${detection.bbox[3] * 100}%`,
              }}
            />
          </div>
        )}
      </div>
      {detection && (
        <span className="tile__badge">
          ● {labelEs[detection.label] ?? detection.label.toUpperCase()}{" "}
          {Math.round(detection.score * 100)}%
        </span>
      )}
      <span className="tile__label">{camera.name}</span>
    </div>
  );
}
