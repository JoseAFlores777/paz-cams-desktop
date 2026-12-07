import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useParams } from "react-router-dom";
import { api } from "../lib/api";
import { labelEs } from "../lib/labels";
import type {
  Camera,
  CameraPreset,
  FollowGuide,
  PtzDirection,
  TrackObject,
  TrackerMessage,
} from "../types";
import { DEFAULT_GUIDE, GuideBox, clampGuide } from "./GuideBox";
import { PtzJoystick } from "./PtzJoystick";
import { useFollowState, useTrackerEvents, useTracks } from "../hooks/useTrackerEvents";
import { WebRtcPlayer } from "./WebRtcPlayer";

const deviceEs: Record<string, string> = {
  mps: "GPU de Apple",
  cuda: "GPU NVIDIA",
  cpu: "CPU, más lento",
};

/** Preset al que va la cámara si pierde de vista a quien sigue. Se guarda
 *  por cámara en este equipo (no en la base). */
function useLostPreset(cameraId: string | undefined) {
  const key = cameraId ? `paz-cams:lost-preset:${cameraId}` : null;
  const [value, setValue] = useState<number | null>(null);
  useEffect(() => {
    const saved = key ? localStorage.getItem(key) : null;
    setValue(saved ? Number(saved) : null);
  }, [key]);
  const save = (v: number | null) => {
    setValue(v);
    if (!key) return;
    if (v === null) localStorage.removeItem(key);
    else localStorage.setItem(key, String(v));
  };
  return [value, save] as const;
}

/** Cuadro guía del seguimiento, por cámara en este equipo (como el preset
 *  de respaldo). `setLive` cambia lo que se ve mientras se arrastra; `save`
 *  lo guarda. */
function useFollowGuide(cameraId: string | undefined) {
  const key = cameraId ? `paz-cams:follow-guide:${cameraId}` : null;
  const [value, setValue] = useState<FollowGuide>(DEFAULT_GUIDE);
  useEffect(() => {
    let saved: FollowGuide = DEFAULT_GUIDE;
    try {
      const raw = key ? localStorage.getItem(key) : null;
      if (raw) saved = clampGuide(JSON.parse(raw));
    } catch {
      // Guardado roto: el de fábrica.
    }
    setValue(saved);
  }, [key]);
  const save = (g: FollowGuide) => {
    setValue(g);
    if (key) localStorage.setItem(key, JSON.stringify(g));
  };
  return [value, save, setValue] as const;
}

/** El punto que la cámara mantiene en el cuadro guía: el pecho de una
 *  persona, el centro de un objeto (como `aim_point` en `autotrack.rs`). */
function aimPoint(o: TrackObject) {
  return { x: o.x + o.w / 2, y: o.y + o.h * (o.label === "person" ? 0.3 : 0.5) };
}

function boxTag(o: TrackObject) {
  return o.label === "person" ? `#${o.id}` : `${labelEs[o.label] ?? o.label} #${o.id}`;
}

export function CameraDetailPage() {
  const { id } = useParams<{ id: string }>();
  const [camera, setCamera] = useState<Camera | null>(null);
  const [presets, setPresets] = useState<CameraPreset[]>([]);
  const [trackerOn, setTrackerOn] = useState(false);
  // El tracker tarda unos segundos en cargar el modelo y abrir el RTSP:
  // "started" llega cuando ya está detectando.
  const [trackerReady, setTrackerReady] = useState(false);
  const [trackerError, setTrackerError] = useState<string | null>(null);
  const [device, setDevice] = useState<string | null>(null);
  const [followError, setFollowError] = useState<string | null>(null);
  const [lostPreset, setLostPreset] = useLostPreset(id);
  const [guide, saveGuide, setGuideLive] = useFollowGuide(id);
  const [showPresetModal, setShowPresetModal] = useState(false);
  const [newPresetNum, setNewPresetNum] = useState(1);
  const [newPresetName, setNewPresetName] = useState("");

  const objects = useTracks(camera?.slug ?? "");
  const follow = useFollowState(camera?.id, camera?.slug);
  const following = follow !== null && follow.state !== "idle";
  // Las cajas grandes (gente cerca) abajo y las pequeñas encima: así se
  // puede tocar a alguien del fondo aunque quede dentro de otra caja.
  const boxes = useMemo(
    () => [...objects].sort((a, b) => b.w * b.h - a.w * a.h),
    [objects],
  );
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
      if (msg.type === "started" || msg.type === "tracks" || msg.type === "detection") {
        setTrackerReady(true);
        setTrackerError(null);
        if (msg.type === "started") setDevice(msg.device ?? null);
      } else if (msg.type === "error") {
        setTrackerError(msg.message);
      } else if (msg.type === "stopped") {
        setTrackerOn(false);
        setTrackerReady(false);
        setDevice(null);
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

  // Si el preset de respaldo se borró de la lista, no se usa.
  const fallbackPreset =
    lostPreset !== null && presets.some((p) => p.preset_number === lostPreset)
      ? lostPreset
      : null;

  const startFollow = async (trackId: number) => {
    if (!camera) return;
    setFollowError(null);
    try {
      await api.followTarget(camera.id, trackId, fallbackPreset, guide);
    } catch (e) {
      setFollowError(String(e));
    }
  };

  const commitGuide = (g: FollowGuide) => {
    saveGuide(g);
    if (camera) api.setFollowGuide(camera.id, g).catch(console.error);
  };
  const followed = following ? objects.find((o) => o.id === follow?.target_id) : undefined;

  const releaseFollow = useCallback(() => {
    if (camera) api.releaseTarget(camera.id).catch(console.error);
  }, [camera]);

  // Esc suelta a quien se sigue, sin tener que buscar el botón.
  useEffect(() => {
    if (!following) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") releaseFollow();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [following, releaseFollow]);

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
          {boxes.map((o) => {
            const isTarget = following && follow?.target_id === o.id;
            const tag = boxTag(o);
            return (
              <button
                key={o.id}
                type="button"
                className={[
                  "track-box",
                  isTarget ? "track-box--followed" : "",
                  o.y < 0.06 ? "track-box--tag-inside" : "",
                ].join(" ")}
                style={{
                  left: `${o.x * 100}%`,
                  top: `${o.y * 100}%`,
                  width: `${o.w * 100}%`,
                  height: `${o.h * 100}%`,
                }}
                disabled={!camera.ptz_enabled}
                onClick={() => startFollow(o.id)}
                title={isTarget ? `Siguiendo a ${tag}` : `Seguir a ${tag}`}
                aria-label={isTarget ? `Siguiendo a ${tag}` : `Seguir a ${tag}`}
              >
                <span className="track-box__tag">
                  {isTarget ? `Siguiendo ${tag}` : tag}
                </span>
              </button>
            );
          })}
          {following && (
            <GuideBox
              guide={guide}
              onChange={setGuideLive}
              onCommit={commitGuide}
              aim={followed ? aimPoint(followed) : null}
            />
          )}
          <span className="badge badge--live">EN VIVO</span>
        </div>

        <div className="detail__controls">
          <section className="card">
            <header>
              <h3>Seguir a una persona</h3>
            </header>
            <button
              className={`btn ${trackerOn ? "btn--danger" : "btn--primary"} btn--block`}
              onClick={toggleTracker}
            >
              {trackerOn ? "■ Detener detector" : "▶ Iniciar detector"}
            </button>
            {trackerOn && !trackerError && (
              <p className={`small tracker-status${trackerReady ? " tracker-status--ok" : ""}`}>
                {trackerReady
                  ? `● Detector activo${device ? ` (${deviceEs[device] ?? device})` : ""}`
                  : "Iniciando el detector..."}
              </p>
            )}
            {trackerError && (
              <p className="small tracker-status tracker-status--error">⚠ {trackerError}</p>
            )}

            {following && follow && (
              <div className={`follow-status follow-status--${follow.state}`}>
                <span>
                  {follow.state === "following"
                    ? `● Siguiendo a #${follow.target_id}`
                    : `Buscando a #${follow.target_id}...`}
                </span>
                <button className="btn btn--small" onClick={releaseFollow} title="Esc">
                  Soltar
                </button>
              </div>
            )}
            {following && (
              <p className="small follow-hint">
                Mientras el punto amarillo esté dentro del cuadro guía, la cámara no se mueve.
                Muévelo desde su etiqueta y cambia su tamaño desde las esquinas.{" "}
                <button
                  className="link-btn"
                  onClick={() => commitGuide(DEFAULT_GUIDE)}
                >
                  Volver al de fábrica
                </button>
              </p>
            )}
            {!following && trackerReady && camera.ptz_enabled && (
              <p className="small follow-hint">
                {follow?.reason ? `Se dejó de seguir: ${follow.reason}. ` : ""}
                Toca a una persona en el video para que la cámara la siga.
              </p>
            )}
            {!camera.ptz_enabled && (
              <p className="muted small">
                Esta cámara no tiene el PTZ habilitado: se ve quién detecta, pero no puede seguir.
              </p>
            )}
            {followError && (
              <p className="small tracker-status tracker-status--error">⚠ {followError}</p>
            )}

            {camera.ptz_enabled && (
              <label className="field">
                Si se pierde de vista
                <select
                  value={fallbackPreset ?? ""}
                  onChange={(e) =>
                    setLostPreset(e.target.value === "" ? null : Number(e.target.value))
                  }
                >
                  <option value="">Quedarse quieta</option>
                  {presets.map((p) => (
                    <option key={p.id} value={p.preset_number}>
                      Ir a «{p.name}»
                    </option>
                  ))}
                </select>
              </label>
            )}
            <p className="muted small">
              Si alguien se cruza, espera unos segundos a que reaparezca. El joystick,
              «Ir a inicio» y los presets devuelven el control manual; el zoom no.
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
