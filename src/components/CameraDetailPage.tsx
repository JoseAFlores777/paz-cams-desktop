import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link, useParams } from "react-router-dom";
import { api } from "../lib/api";
import { labelOf } from "../lib/labels";
import type {
  Camera,
  CameraPreset,
  FollowGuide,
  PtzDirection,
  TrackObject,
  TrackerMessage,
} from "../types";
import { DEFAULT_GUIDE, GuideBox, clampGuide } from "./GuideBox";
import { Icon } from "./Icon";
import { Modal, isTypingOrModal } from "./Modal";
import { PtzJoystick } from "./PtzJoystick";
import { useFollowState, useTrackerEvents, useTracks } from "../hooks/useTrackerEvents";
import { WebRtcPlayer } from "./WebRtcPlayer";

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

/** Los mensajes del detector están escritos para quien lo programa: aquí se
 *  dicen para el operador. Los que se arreglan solos van como aviso. */
function trackerProblem(raw: string): { level: "warn" | "error"; text: string } {
  if (raw.includes("Stream caído") || raw.includes("reconectando")) {
    return { level: "warn", text: "Se cortó la imagen de la cámara. El detector se está reconectando." };
  }
  if (raw.includes("Falló la GPU")) {
    return { level: "warn", text: "Falló la tarjeta gráfica. El detector sigue, más lento." };
  }
  if (raw.includes("Falta el modelo") || raw.includes("Falta el detector") || raw.includes("Falta ultralytics")) {
    return { level: "error", text: "El detector no está bien instalado. Avisa al encargado técnico." };
  }
  if (raw.includes("RTSP") || raw.includes("no está mandando imagen")) {
    return {
      level: "error",
      text: "El detector no recibe imagen de la cámara. Revisa que esté encendida y vuelve a intentar.",
    };
  }
  if (raw.includes("se cerró inesperadamente")) {
    return { level: "error", text: "El detector se cerró. Vuelve a encenderlo." };
  }
  return { level: "error", text: "El detector tuvo un problema." };
}

/** Por qué se dejó de seguir, en palabras del operador (`reason` viene de
 *  `autotrack.rs` y de `commands.rs`). */
function stopReason(reason: string, lostPresetName: string | null): string {
  if (reason === "Se perdió de vista") {
    return lostPresetName
      ? `Se perdió de vista. La cámara fue a «${lostPresetName}».`
      : "Se perdió de vista. La cámara se quedó quieta.";
  }
  if (reason === "Control manual") return "Dejó de seguir: moviste la cámara.";
  if (reason === "Se llamó un preset") return "Dejó de seguir: fuiste a una posición guardada.";
  if (reason === "El detector se detuvo") return "Dejó de seguir: se apagó el detector.";
  return `Dejó de seguir: ${reason.charAt(0).toLowerCase()}${reason.slice(1)}.`;
}

const ARROWS: Record<string, [number, number]> = {
  ArrowUp: [0, -1],
  ArrowDown: [0, 1],
  ArrowLeft: [-1, 0],
  ArrowRight: [1, 0],
};

/** La dirección de las flechas apretadas (dos a la vez = diagonal). */
function arrowDirection(held: Set<string>): PtzDirection | null {
  let x = 0;
  let y = 0;
  for (const k of held) {
    const d = ARROWS[k];
    if (d) {
      x += d[0];
      y += d[1];
    }
  }
  const v = y < 0 ? "up" : y > 0 ? "down" : "";
  const h = x < 0 ? "left" : x > 0 ? "right" : "";
  if (v && h) return `${v}_${h}` as PtzDirection;
  return (v || h || null) as PtzDirection | null;
}

const SHORTCUTS: [string[], string][] = [
  [["←", "↑", "→", "↓"], "Mover (con Shift, despacio)"],
  [["+", "−"], "Acercar y alejar"],
  [["1", "…", "9"], "Ir a una posición guardada"],
  [["H"], "Ir a inicio"],
  [["Esc"], "Dejar de seguir"],
];

/** El primer número de preset libre (la cámara guarda del 1 al 254). */
function nextFreePreset(presets: CameraPreset[]): number {
  const used = new Set(presets.map((p) => p.preset_number));
  for (let n = 1; n <= 254; n++) if (!used.has(n)) return n;
  return 254;
}

type SaveDialog = { target: number | "new"; name: string };

export function CameraDetailPage() {
  const { id } = useParams<{ id: string }>();
  const [camera, setCamera] = useState<Camera | null>(null);
  const [presets, setPresets] = useState<CameraPreset[]>([]);
  const [trackerOn, setTrackerOn] = useState(false);
  // El tracker tarda unos segundos en cargar el modelo y abrir el RTSP:
  // "started" llega cuando ya está detectando.
  const [trackerReady, setTrackerReady] = useState(false);
  const [trackerError, setTrackerError] = useState<string | null>(null);
  const [followError, setFollowError] = useState<string | null>(null);
  const [controlError, setControlError] = useState<string | null>(null);
  const [lostPreset, setLostPreset] = useLostPreset(id);
  const [guide, saveGuide, setGuideLive] = useFollowGuide(id);
  const [saveDialog, setSaveDialog] = useState<SaveDialog | null>(null);
  const [showHelp, setShowHelp] = useState(false);
  const [videoNote, setVideoNote] = useState<string | null>(null);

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

  // Los fallos al mover la cámara se ven un momento debajo de los controles.
  const reportControl = useCallback((e: unknown) => {
    console.error(e);
    setControlError("La cámara no recibió la orden. Revisa que esté conectada.");
  }, []);
  useEffect(() => {
    if (!controlError) return;
    const t = setTimeout(() => setControlError(null), 6000);
    return () => clearTimeout(t);
  }, [controlError]);

  const handleMove = useCallback(
    (direction: PtzDirection | null, panSpeed: number, tiltSpeed: number) => {
      if (!camera) return;
      if (direction === null) {
        api.ptzStop(camera.id).catch(reportControl);
        return;
      }
      if (moveDebounce.current) clearTimeout(moveDebounce.current);
      moveDebounce.current = setTimeout(() => {
        api.ptzMove(camera.id, direction, panSpeed, tiltSpeed).catch(reportControl);
      }, 30);
    },
    [camera, reportControl],
  );

  const handleRelease = useCallback(() => {
    if (camera) api.ptzStop(camera.id).catch(reportControl);
  }, [camera, reportControl]);

  const toggleTracker = async () => {
    if (!camera) return;
    if (trackerOn) {
      try {
        await api.stopTracker(camera.id);
      } catch (e) {
        console.error(e);
      }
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
  const fallback = presets.find((p) => p.preset_number === lostPreset) ?? null;

  const changeLostPreset = (value: number | null) => {
    setLostPreset(value);
    // Vale también para quien se está siguiendo ahora.
    if (camera) api.setFollowLostPreset(camera.id, value).catch(console.error);
  };

  const startFollow = async (trackId: number) => {
    if (!camera) return;
    setFollowError(null);
    try {
      await api.followTarget(camera.id, trackId, fallback?.preset_number ?? null, guide);
    } catch (e) {
      setFollowError(String(e));
    }
  };

  const commitGuide = (g: FollowGuide) => {
    saveGuide(g);
    if (camera) api.setFollowGuide(camera.id, g).catch(console.error);
  };
  const guideChanged = (["x", "y", "w", "h"] as const).some(
    (k) => Math.abs(guide[k] - DEFAULT_GUIDE[k]) > 0.001,
  );
  const followed = following ? objects.find((o) => o.id === follow?.target_id) : undefined;

  const releaseFollow = useCallback(() => {
    if (camera) api.releaseTarget(camera.id).catch(console.error);
  }, [camera]);

  const recall = useCallback(
    (p: CameraPreset) => {
      if (camera) api.recallPreset(camera.id, p.preset_number).catch(reportControl);
    },
    [camera, reportControl],
  );
  const goHome = useCallback(() => {
    if (camera) api.ptzHome(camera.id).catch(reportControl);
  }, [camera, reportControl]);

  // Por qué se dejó de seguir: queda en el panel y se ve unos segundos
  // sobre el video, donde está mirando el operador.
  const reasonText =
    follow?.state === "idle" && follow.reason ? stopReason(follow.reason, fallback?.name ?? null) : null;
  useEffect(() => {
    setVideoNote(reasonText);
    if (!reasonText) return;
    const t = setTimeout(() => setVideoNote(null), 6000);
    return () => clearTimeout(t);
  }, [reasonText]);

  // Atajos de teclado. Se leen por referencia para no rearmarlos (y perder
  // las flechas apretadas) cada vez que cambia algo.
  const live = useRef({ presets, following, releaseFollow, recall, goHome, reportControl });
  live.current = { presets, following, releaseFollow, recall, goHome, reportControl };
  useEffect(() => {
    if (!camera) return;
    const held = new Set<string>();
    let zooming = false;
    const send = (slow: boolean) => {
      const d = arrowDirection(held);
      const r = live.current.reportControl;
      if (d) api.ptzMove(camera.id, d, slow ? 4 : 12, slow ? 3 : 10).catch(r);
      else api.ptzStop(camera.id).catch(r);
    };
    const stopAll = () => {
      if (held.size) {
        held.clear();
        api.ptzStop(camera.id).catch(console.error);
      }
      if (zooming) {
        zooming = false;
        api.ptzZoomStop(camera.id).catch(console.error);
      }
    };
    const onDown = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || isTypingOrModal(e)) return;
      if (e.key === "Escape") {
        if (live.current.following) live.current.releaseFollow();
        return;
      }
      if (!camera.ptz_enabled) return;
      if (e.key in ARROWS) {
        e.preventDefault();
        if (held.has(e.key)) return;
        held.add(e.key);
        send(e.shiftKey);
        return;
      }
      if (e.repeat) return;
      const r = live.current.reportControl;
      if (e.key === "+" || e.key === "=") {
        zooming = true;
        api.ptzZoomIn(camera.id).catch(r);
      } else if (e.key === "-" || e.key === "_") {
        zooming = true;
        api.ptzZoomOut(camera.id).catch(r);
      } else if (e.key === "h" || e.key === "H" || e.key === "Home") {
        live.current.goHome();
      } else if (/^[1-9]$/.test(e.key)) {
        const p = live.current.presets[Number(e.key) - 1];
        if (p) live.current.recall(p);
      }
    };
    const onUp = (e: KeyboardEvent) => {
      if (e.key in ARROWS && held.delete(e.key)) send(e.shiftKey);
      if (zooming && ["+", "=", "-", "_"].includes(e.key)) {
        zooming = false;
        api.ptzZoomStop(camera.id).catch(console.error);
      }
    };
    window.addEventListener("keydown", onDown);
    window.addEventListener("keyup", onUp);
    // Sin esto, una flecha apretada al cambiar de ventana deja la cámara
    // girando.
    window.addEventListener("blur", stopAll);
    return () => {
      window.removeEventListener("keydown", onDown);
      window.removeEventListener("keyup", onUp);
      window.removeEventListener("blur", stopAll);
      stopAll();
    };
  }, [camera]);

  const savePreset = async () => {
    if (!camera || !saveDialog || !saveDialog.name.trim()) return;
    const num = saveDialog.target === "new" ? nextFreePreset(presets) : saveDialog.target;
    try {
      const p = await api.savePreset(camera.id, num, saveDialog.name.trim());
      setPresets((prev) =>
        [...prev.filter((x) => x.preset_number !== num), p].sort(
          (a, b) => a.preset_number - b.preset_number,
        ),
      );
      setSaveDialog(null);
    } catch (e) {
      console.error(e);
      setControlError("No se pudo guardar la posición. Revisa que la cámara esté conectada.");
      setSaveDialog(null);
    }
  };

  const deletePreset = async (p: CameraPreset) => {
    try {
      await api.deletePreset(p.id);
      setPresets((prev) => prev.filter((x) => x.id !== p.id));
      if (lostPreset === p.preset_number) changeLostPreset(null);
    } catch (e) {
      console.error(e);
    }
    setSaveDialog(null);
  };

  if (!camera) return <div className="page__empty">Cargando…</div>;

  const replacing =
    saveDialog && saveDialog.target !== "new"
      ? presets.find((p) => p.preset_number === saveDialog.target) ?? null
      : null;
  const problem = trackerError ? trackerProblem(trackerError) : null;

  return (
    <div className="page">
      <div className="page__header">
        <div className="page__title">
          <Link to="/live" className="btn btn--ghost btn--icon" title="Volver a En vivo" aria-label="Volver a En vivo">
            <Icon name="back" size={18} />
          </Link>
          <h2>{camera.name}</h2>
          {camera.location && <span className="page__subtitle">{camera.location}</span>}
        </div>
      </div>

      <div className="detail">
        <div className="detail__main">
          <div className="detail__stage">
            <div className="detail__video">
              <WebRtcPlayer slug={camera.slug} />
              {boxes.map((o) => {
                const isTarget = following && follow?.target_id === o.id;
                const kind = o.label === "person" ? null : labelOf(o.label);
                const tag = isTarget ? "Siguiendo" : kind;
                return (
                  <button
                    key={o.id}
                    type="button"
                    className={[
                      "track-box",
                      isTarget ? "track-box--followed" : "",
                      following && !isTarget ? "track-box--dim" : "",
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
                    title={isTarget ? "Siguiendo" : `Seguir: ${kind ?? "persona"}`}
                    aria-label={isTarget ? "Siguiendo" : `Seguir: ${kind ?? "persona"}`}
                  >
                    {tag && <span className="track-box__tag">{tag}</span>}
                  </button>
                );
              })}
              {/* Mientras el detector esté prendido, aunque se pierda a quien
                  se seguía: así no desaparece y se puede acomodar antes. */}
              {(following || trackerReady) && (
                <GuideBox
                  guide={guide}
                  onChange={setGuideLive}
                  onCommit={commitGuide}
                  aim={followed ? aimPoint(followed) : null}
                  active={following}
                />
              )}
              {following && follow ? (
                <div className={`video-status video-status--${follow.state}`} role="status">
                  <span className="dot" />
                  {follow.state === "following" ? (
                    <>
                      Siguiendo · <kbd>Esc</kbd> para soltar
                    </>
                  ) : (
                    "Buscando…"
                  )}
                </div>
              ) : videoNote ? (
                <div className="video-status video-status--lost" role="status">
                  {videoNote}
                </div>
              ) : null}
              {!following && trackerReady && camera.ptz_enabled && boxes.length > 0 && !videoNote && (
                <div className="video-hint">Toca a una persona para que la cámara la siga</div>
              )}
            </div>
          </div>

          <div className="controls-bar">
            {camera.ptz_enabled ? (
              <>
                <div className="controls-bar__ptz">
                  <PtzJoystick onMove={handleMove} onRelease={handleRelease} />
                  <div className="zoom-col">
                    <button
                      className="btn"
                      title="Acercar (tecla +)"
                      onPointerDown={() => api.ptzZoomIn(camera.id).catch(reportControl)}
                      onPointerUp={() => api.ptzZoomStop(camera.id).catch(console.error)}
                      onPointerLeave={() => api.ptzZoomStop(camera.id).catch(console.error)}
                    >
                      <Icon name="plus" /> Acercar
                    </button>
                    <button
                      className="btn"
                      title="Alejar (tecla −)"
                      onPointerDown={() => api.ptzZoomOut(camera.id).catch(reportControl)}
                      onPointerUp={() => api.ptzZoomStop(camera.id).catch(console.error)}
                      onPointerLeave={() => api.ptzZoomStop(camera.id).catch(console.error)}
                    >
                      <Icon name="minus" /> Alejar
                    </button>
                    <button className="btn" title="Ir a la posición de inicio (tecla H)" onClick={goHome}>
                      <Icon name="home" /> Inicio
                    </button>
                  </div>
                </div>
                <div className="controls-bar__sep" />
                <div className="presets">
                  <div className="presets__head">
                    <span className="presets__title">Posiciones guardadas</span>
                    <button
                      className="btn btn--ghost btn--small"
                      onClick={() => setSaveDialog({ target: "new", name: "" })}
                    >
                      <Icon name="plus" size={14} /> Guardar posición
                    </button>
                  </div>
                  {presets.length > 0 ? (
                    <div className="presets__list">
                      {presets.map((p, i) => (
                        <button
                          key={p.id}
                          className="btn"
                          onClick={() => recall(p)}
                          title={i < 9 ? `Ir a «${p.name}» (tecla ${i + 1})` : `Ir a «${p.name}»`}
                        >
                          {i < 9 && <kbd>{i + 1}</kbd>}
                          {p.name}
                        </button>
                      ))}
                    </div>
                  ) : (
                    <p className="no-ptz">
                      Todavía no hay posiciones guardadas. Mueve la cámara y pulsa «Guardar posición».
                    </p>
                  )}
                  {controlError && <p className="form-error">{controlError}</p>}
                </div>
              </>
            ) : (
              <p className="no-ptz">Esta cámara no se puede mover desde la app.</p>
            )}
          </div>
        </div>

        <aside className="panel" aria-label="Seguimiento">
          <div className="panel__head">
            <h3>Seguir a una persona</h3>
            <button
              className="btn btn--ghost btn--icon btn--small"
              title="Ayuda y atajos de teclado"
              aria-label="Ayuda y atajos de teclado"
              aria-expanded={showHelp}
              onClick={() => setShowHelp((v) => !v)}
            >
              <Icon name="help" />
            </button>
          </div>

          {showHelp && (
            <div className="help">
              <ul>
                <li>Enciende el detector y toca a una persona en el video: la cámara la sigue sola.</li>
                <li>
                  Mientras su punto amarillo esté dentro del cuadro guía, la cámara no se mueve. Con el
                  mouse sobre el video, arrastra la etiqueta del cuadro para moverlo y sus esquinas para
                  cambiar el tamaño.
                </li>
                <li>Si alguien se cruza, espera unos segundos a que reaparezca.</li>
                <li>Mover la cámara a mano (joystick, Inicio o una posición) deja de seguir; el zoom no.</li>
              </ul>
              <dl className="shortcuts">
                {SHORTCUTS.map(([keys, what]) => (
                  <div key={what} style={{ display: "contents" }}>
                    <dt>
                      {keys.map((k) => (
                        <kbd key={k}>{k}</kbd>
                      ))}
                    </dt>
                    <dd>{what}</dd>
                  </div>
                ))}
              </dl>
            </div>
          )}

          {!camera.ptz_enabled && (
            <p className="notice">
              Esta cámara no se puede mover desde la app: se ve a quién detecta, pero no lo sigue.
            </p>
          )}

          {!trackerOn ? (
            <>
              {!showHelp && (
                <p className="panel__lead">Enciende el detector y toca a una persona: la cámara la sigue sola.</p>
              )}
              <button className="btn btn--primary btn--big btn--block" onClick={toggleTracker}>
                <Icon name="play" /> Detectar personas
              </button>
            </>
          ) : following && follow ? (
            <div className={`follow-box follow-box--${follow.state}`}>
              <div className="follow-box__state">
                <span className="dot" />
                {follow.state === "following" ? "Siguiendo" : "Buscando…"}
              </div>
              <button className="btn btn--big btn--block" onClick={releaseFollow}>
                Soltar <kbd>Esc</kbd>
              </button>
            </div>
          ) : trackerReady && !problem ? (
            <div className="status-line status-line--ok" role="status">
              <span className="dot" /> Detector listo
            </div>
          ) : !problem ? (
            <div className="status-line" role="status">
              <span className="spinner" style={{ width: 14, height: 14, borderWidth: 2 }} />
              Preparando el detector…
            </div>
          ) : null}

          {!following && reasonText && <p className="notice">{reasonText}</p>}

          {problem && (
            <div className={`notice notice--${problem.level}`} role="alert">
              {problem.text}
              <details>
                <summary>Ver detalle</summary>
                <p>{trackerError}</p>
              </details>
            </div>
          )}
          {followError && <p className="notice notice--error">{followError}</p>}

          {camera.ptz_enabled && trackerOn && (
            <label className="field">
              Si se pierde de vista
              <select
                value={fallback?.preset_number ?? ""}
                onChange={(e) => changeLostPreset(e.target.value === "" ? null : Number(e.target.value))}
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

          {trackerOn && (
            <div className="panel__footer">
              <button className="btn btn--ghost btn--small" onClick={toggleTracker}>
                <Icon name="stop" size={14} /> Apagar detector
              </button>
              {guideChanged && (
                <button
                  className="btn btn--ghost btn--small"
                  onClick={() => commitGuide(DEFAULT_GUIDE)}
                  title="Devolver el cuadro guía a su tamaño y lugar de fábrica"
                >
                  Restablecer cuadro
                </button>
              )}
            </div>
          )}
        </aside>
      </div>

      {saveDialog && (
        <Modal
          title="Guardar esta posición"
          onClose={() => setSaveDialog(null)}
          actions={
            <>
              {replacing && (
                <button
                  className="btn btn--ghost btn--danger-hover"
                  style={{ marginRight: "auto" }}
                  onClick={() => deletePreset(replacing)}
                >
                  <Icon name="trash" size={14} /> Borrar «{replacing.name}»
                </button>
              )}
              <button className="btn" onClick={() => setSaveDialog(null)}>
                Cancelar
              </button>
              <button className="btn btn--primary" onClick={savePreset} disabled={!saveDialog.name.trim()}>
                Guardar
              </button>
            </>
          }
        >
          <p className="hint">Guarda adónde apunta la cámara ahora, con su zoom.</p>
          <label className="field">
            Nombre
            <input
              value={saveDialog.name}
              onChange={(e) => setSaveDialog({ ...saveDialog, name: e.target.value })}
              onKeyDown={(e) => e.key === "Enter" && savePreset()}
              placeholder="Ej.: Púlpito"
            />
          </label>
          {presets.length > 0 && (
            <label className="field">
              Guardar como
              <select
                value={saveDialog.target}
                onChange={(e) => {
                  const v = e.target.value === "new" ? "new" : Number(e.target.value);
                  const p = v === "new" ? null : presets.find((x) => x.preset_number === v);
                  setSaveDialog({ target: v, name: p ? p.name : saveDialog.name });
                }}
              >
                <option value="new">Una posición nueva</option>
                {presets.map((p) => (
                  <option key={p.id} value={p.preset_number}>
                    Reemplazar «{p.name}»
                  </option>
                ))}
              </select>
            </label>
          )}
        </Modal>
      )}
    </div>
  );
}
