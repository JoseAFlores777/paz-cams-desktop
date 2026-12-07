import { useCallback, useEffect, useRef, useState } from "react";
import { useParams } from "react-router-dom";
import { api } from "../lib/api";
import type { Camera, CameraPreset, PtzDirection, TrackerMessage } from "../types";
import { PtzJoystick } from "./PtzJoystick";
import { useCameraTrackerState, useTrackerEvents } from "../hooks/useTrackerEvents";
import { WebRtcPlayer } from "./WebRtcPlayer";

export function CameraDetailPage() {
  const { id } = useParams<{ id: string }>();
  const [camera, setCamera] = useState<Camera | null>(null);
  const [presets, setPresets] = useState<CameraPreset[]>([]);
  const [trackerOn, setTrackerOn] = useState(false);
  // El tracker tarda unos segundos en cargar el modelo y abrir el RTSP:
  // "started" llega cuando ya está detectando.
  const [trackerReady, setTrackerReady] = useState(false);
  const [trackerError, setTrackerError] = useState<string | null>(null);
  const [showPresetModal, setShowPresetModal] = useState(false);
  const [newPresetNum, setNewPresetNum] = useState(1);
  const [newPresetName, setNewPresetName] = useState("");

  const detection = useCameraTrackerState(camera?.slug ?? "");
  const moveDebounce = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    if (!id) return;
    api.getCamera(id).then((c) => c && setCamera(c));
    api.listPresets(id).then(setPresets);
    api.isTrackerRunning(id).then((running) => {
      setTrackerOn(running);
      setTrackerReady(running);
    });
  }, [id]);

  const slug = camera?.slug;
  const onTrackerEvent = useCallback(
    (msg: TrackerMessage) => {
      if (msg.camera_slug !== slug) return;
      if (msg.type === "started" || msg.type === "detection") {
        setTrackerReady(true);
        setTrackerError(null);
      } else if (msg.type === "error") {
        setTrackerError(msg.message);
      } else if (msg.type === "stopped") {
        setTrackerOn(false);
        setTrackerReady(false);
      }
    },
    [slug],
  );
  useTrackerEvents(onTrackerEvent);

  const handleMove = useCallback(
    (direction: PtzDirection | null, panSpeed: number, tiltSpeed: number) => {
      if (!camera) return;
      if (direction === null) {
        api.ptzStop(camera.id).catch(console.error);
        return;
      }
      if (moveDebounce.current) clearTimeout(moveDebounce.current);
      moveDebounce.current = setTimeout(() => {
        api.ptzMove(camera.id, direction, panSpeed, tiltSpeed).catch(console.error);
      }, 30);
    },
    [camera],
  );

  const handleRelease = useCallback(() => {
    if (camera) api.ptzStop(camera.id).catch(console.error);
  }, [camera]);

  const toggleTracker = async () => {
    if (!camera) return;
    if (trackerOn) {
      await api.stopTracker(camera.id);
      setTrackerOn(false);
      setTrackerReady(false);
    } else {
      setTrackerError(null);
      setTrackerReady(false);
      try {
        await api.startTracker(camera.id);
        setTrackerOn(true);
      } catch (e) {
        setTrackerError(String(e));
      }
    }
  };

  const createPreset = async () => {
    if (!camera || !newPresetName.trim()) return;
    const p = await api.savePreset(camera.id, newPresetNum, newPresetName.trim());
    setPresets((prev) => [...prev, p].sort((a, b) => a.preset_number - b.preset_number));
    setShowPresetModal(false);
    setNewPresetName("");
  };

  if (!camera) return <div className="page__empty">Cargando...</div>;

  return (
    <div className="page">
      <div className="page__header">
        <div>
          <h2>{camera.name}</h2>
          <small className="muted">
            {camera.location} · {camera.ip_address}
          </small>
        </div>
      </div>

      <div className="detail">
        <div className="detail__video">
          <WebRtcPlayer slug={camera.slug} muted={false} />
          {detection && (
            <div
              className="detail__bbox"
              style={{
                left: `${detection.bbox[0] * 100}%`,
                top: `${detection.bbox[1] * 100}%`,
                width: `${detection.bbox[2] * 100}%`,
                height: `${detection.bbox[3] * 100}%`,
              }}
            >
              <span>
                {detection.label} {Math.round(detection.score * 100)}%
              </span>
            </div>
          )}
          <span className="badge badge--live">EN VIVO</span>
        </div>

        <div className="detail__controls">
          <section className="card">
            <header>
              <h3>Detección IA</h3>
            </header>
            <button
              className={`btn ${trackerOn ? "btn--danger" : "btn--primary"} btn--block`}
              onClick={toggleTracker}
            >
              {trackerOn ? "■ Detener tracking" : "▶ Iniciar tracking"}
            </button>
            {trackerOn && !trackerError && (
              <p className={`small tracker-status${trackerReady ? " tracker-status--ok" : ""}`}>
                {trackerReady ? "● Detector activo" : "Iniciando el detector..."}
              </p>
            )}
            {trackerError && (
              <p className="small tracker-status tracker-status--error">⚠ {trackerError}</p>
            )}
            <p className="muted small">
              Detecta personas y objetos.
              {camera.tracking_enabled
                ? " Auto-tracking activo: la cámara seguirá al sujeto."
                : " La cámara no se moverá sola: activa el auto-tracking de esta cámara en Configuración."}
            </p>
          </section>

          <section className="card">
            <header>
              <h3>Control PTZ</h3>
            </header>
            {camera.ptz_enabled ? (
              <>
                <PtzJoystick onMove={handleMove} onRelease={handleRelease} />
                <div className="zoom-row">
                  <button
                    className="btn"
                    onPointerDown={() => api.ptzZoomIn(camera.id)}
                    onPointerUp={() => api.ptzZoomStop(camera.id)}
                    onPointerLeave={() => api.ptzZoomStop(camera.id)}
                  >
                    🔍 + Acercar
                  </button>
                  <button
                    className="btn"
                    onPointerDown={() => api.ptzZoomOut(camera.id)}
                    onPointerUp={() => api.ptzZoomStop(camera.id)}
                    onPointerLeave={() => api.ptzZoomStop(camera.id)}
                  >
                    🔍 − Alejar
                  </button>
                  <button
                    className="btn btn--block"
                    onClick={() => api.ptzHome(camera.id)}
                  >
                    🏠 Ir a inicio
                  </button>
                </div>
              </>
            ) : (
              <p className="muted">PTZ no habilitado en esta cámara.</p>
            )}
          </section>

          <section className="card">
            <header>
              <h3>Presets</h3>
            </header>
            {presets.length > 0 ? (
              <div className="presets-grid">
                {presets.map((p) => (
                  <button
                    key={p.id}
                    className="btn"
                    onClick={() => api.recallPreset(camera.id, p.preset_number)}
                    title={`Preset #${p.preset_number}`}
                  >
                    {p.name}
                  </button>
                ))}
              </div>
            ) : (
              <p className="muted small">No hay presets guardados.</p>
            )}
            <button
              className="btn btn--block"
              onClick={() => setShowPresetModal(true)}
            >
              + Guardar posición actual
            </button>
          </section>
        </div>
      </div>

      {showPresetModal && (
        <div className="modal-bg" onClick={() => setShowPresetModal(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>Guardar preset</h3>
            <label>
              Número (1-254)
              <input
                type="number"
                min={1}
                max={254}
                value={newPresetNum}
                onChange={(e) => setNewPresetNum(Number(e.target.value))}
              />
            </label>
            <label>
              Nombre
              <input
                value={newPresetName}
                onChange={(e) => setNewPresetName(e.target.value)}
                placeholder="Ej: Vitrina principal"
              />
            </label>
            <div className="modal__actions">
              <button className="btn" onClick={() => setShowPresetModal(false)}>
                Cancelar
              </button>
              <button className="btn btn--primary" onClick={createPreset}>
                Guardar
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
