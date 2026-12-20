import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { api } from "../lib/api";
import { labelOf } from "../lib/labels";
import {
  type FocusMode,
  LOST_AFTER_CHOICES,
  MOD_KEY,
  PREFIX,
  focusKey,
  readFocus,
  gentleKey,
  guideKey,
  lostAfterKey,
  readLostAfter,
  safePresetKey,
} from "../lib/settings";
import type {
  Camera,
  CameraPreset,
  FollowGuide,
  PtzDirection,
  TrackObject,
  TrackerMessage,
} from "../types";
import { DEFAULT_GUIDE, GuideBox, clampGuide } from "./GuideBox";
import { FrameGuideControls, FrameGuideLayer, useFrameGuides } from "./FrameGuides";
import { Icon } from "./Icon";
import { Modal, isTypingOrModal } from "./Modal";
import { PtzJoystick } from "./PtzJoystick";
import { useCameraHealth } from "../hooks/useCameraHealth";
import { useDragOrder } from "../hooks/useDragOrder";
import { useFollowState, useTrackerEvents, useTracks } from "../hooks/useTrackerEvents";
import { OverviewPanel } from "./OverviewPanel";
import { PresetEditor } from "./PresetEditor";
import { PeoplePanel } from "./PeoplePanel";
import { Splitter } from "./Splitter";
import { DEFAULT_SIZES, SIZE_LIMITS, usePanelSizes } from "../hooks/usePanelSizes";
import { personLabel, usePeopleNames } from "../lib/people";
import { WebRtcPlayer } from "./WebRtcPlayer";

/** Plano seguro de la cámara (ver `safePresetKey`). Se guarda por cámara en
 *  este equipo, no en la base. */
function useSafePreset(cameraId: string) {
  const key = safePresetKey(cameraId);
  const [value, setValue] = useState<number | null>(() => {
    const saved = Number(localStorage.getItem(key));
    return Number.isInteger(saved) && saved > 0 ? saved : null;
  });
  const save = (v: number | null) => {
    setValue(v);
    if (v === null) localStorage.removeItem(key);
    else localStorage.setItem(key, String(v));
  };
  return [value, save] as const;
}

/** Segundos sin ver a quien sigue antes del plano seguro (ver
 *  `lostAfterKey`), por cámara en este equipo. */
function useLostAfter(cameraId: string) {
  const [value, setValue] = useState(() => readLostAfter(cameraId));
  const save = (v: number) => {
    setValue(v);
    localStorage.setItem(lostAfterKey(cameraId), String(v));
  };
  return [value, save] as const;
}

/** Modo Suave (ver `gentleKey`), por cámara en este equipo. */
function useGentle(cameraId: string) {
  const key = gentleKey(cameraId);
  const [value, setValue] = useState(() => localStorage.getItem(key) === "1");
  const toggle = useCallback(() => {
    setValue((v) => {
      if (v) localStorage.removeItem(key);
      else localStorage.setItem(key, "1");
      return !v;
    });
  }, [key]);
  return [value, toggle] as const;
}

/** Cómo enfoca la cámara (ver `FocusMode`), por cámara en este equipo. Al
 *  abrir la página se le vuelve a decir a la cámara (salvo el automático de
 *  fábrica, que no se toca si nadie lo cambió): así queda igual aunque se
 *  haya reiniciado, y el seguimiento sabe si tiene que enfocar después del
 *  zoom. */
function useFocusMode(cameraId: string, enabled: boolean) {
  const [mode, setMode] = useState<FocusMode>(() => readFocus(cameraId));
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!enabled) return;
    const saved = readFocus(cameraId);
    if (saved !== "auto") api.setFocusMode(cameraId, saved).catch((e) => setError(String(e)));
  }, [cameraId, enabled]);
  const change = useCallback(
    (next: FocusMode) => {
      setMode(next);
      setError(null);
      if (next === "auto") localStorage.removeItem(focusKey(cameraId));
      else localStorage.setItem(focusKey(cameraId), next);
      api.setFocusMode(cameraId, next).catch((e) => setError(String(e)));
    },
    [cameraId],
  );
  const now = useCallback(() => {
    setError(null);
    api.focusNow(cameraId).catch((e) => setError(String(e)));
  }, [cameraId]);
  return { mode, change, now, error };
}

/** Cuadro guía del seguimiento, por cámara en este equipo (como el plano
 *  seguro). `setLive` cambia lo que se ve mientras se arrastra; `save` lo
 *  guarda. */
function useFollowGuide(cameraId: string) {
  const key = guideKey(cameraId);
  const [value, setValue] = useState<FollowGuide>(() => {
    try {
      const raw = localStorage.getItem(key);
      if (raw) return clampGuide(JSON.parse(raw));
    } catch {
      // Guardado roto: el de fábrica.
    }
    return DEFAULT_GUIDE;
  });
  const save = (g: FollowGuide) => {
    setValue(g);
    localStorage.setItem(key, JSON.stringify(g));
  };
  return [value, save, setValue] as const;
}

/** El punto que la cámara mantiene en el cuadro guía: el pecho de una
 *  persona, el centro de un objeto (como `aim_point` en `autotrack.rs`). */
function aimPoint(o: TrackObject) {
  return { x: o.x + o.w / 2, y: o.y + o.h * (o.label === "person" ? 0.3 : 0.5) };
}

/** La persona que la cámara tiene centrada en el cuadro guía, si se sabe
 *  cuál es (como `pick_near` en `overview.rs`: a menos de 0.3 del centro, y
 *  si hay otra cerca, la otra 0.1 más lejos). */
function centeredPerson(objects: TrackObject[], guide: FollowGuide): TrackObject | null {
  const cx = guide.x + guide.w / 2;
  const cy = guide.y + guide.h / 2;
  const near = objects
    .filter((o) => o.label === "person" && o.h >= 0.06)
    .map((o) => {
      const p = aimPoint(o);
      return { o, d: Math.hypot(p.x - cx, p.y - cy) };
    })
    .filter((n) => n.d <= 0.3)
    .sort((a, b) => a.d - b.d);
  if (near.length === 0) return null;
  if (near.length > 1 && near[1].d - near[0].d < 0.1) return null;
  return near[0].o;
}

/** Dónde detecta el detector, dicho para el operador. */
function deviceLabel(device?: string | null, gpu?: string | null): string | null {
  if (device === "cuda") return gpu ? `la tarjeta gráfica (${gpu})` : "la tarjeta gráfica";
  if (device === "mps") return "la tarjeta gráfica";
  if (device === "cpu") return "el procesador";
  return null;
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
function stopReason(reason: string, safeName: string | null): string {
  if (reason === "Se perdió de vista") {
    return safeName
      ? `Se perdió de vista. La cámara fue a su plano seguro, «${safeName}».`
      : "Se perdió de vista. La cámara se quedó quieta.";
  }
  if (reason === "Control manual") return "Dejó de seguir: moviste la cámara.";
  if (reason === "Se llamó un preset") return "Dejó de seguir: fuiste a una posición guardada.";
  if (reason === "El detector se detuvo") return "Dejó de seguir: se apagó el detector.";
  if (reason === "No se vio a nadie al centro después de apuntar") {
    return "La cámara llegó pero no vio a nadie al centro. Toca a la persona en el video.";
  }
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

/** La tecla de número que se apretó, por su lugar en el teclado y no por la
 *  letra que da: con Shift, «1» da «!». */
function digitOf(code: string): number | null {
  const m = /^(?:Digit|Numpad)([1-9])$/.exec(code);
  return m ? Number(m[1]) : null;
}

const SHORTCUTS: [string[], string][] = [
  [["←", "↑", "→", "↓"], "Mover (con Shift, despacio)"],
  [["+", "−"], "Acercar y alejar"],
  [["1", "…", "9"], "Ir a la posición en ese lugar de la lista (con Shift, despacio)"],
  [["H"], "Ir al plano seguro (si no hay, a inicio)"],
  [["S"], "Modo Suave: todo despacio"],
  [["G"], "Mostrar u ocultar las guías de encuadre (no salen en la transmisión)"],
  [[MOD_KEY, "1", "…", "9"], "Cambiar de cámara"],
  [["Esc"], "Dejar de seguir"],
  [["P"], "Ir a la pestaña Personas (otra vez: volver a Seguir)"],
  [[`${MOD_KEY} + clic`], "Agregar o quitar a alguien del encuadre (también con el + de su caja)"],
];

/** Velocidades del joystick y las flechas: normales y en modo Suave. */
const SPEED = { pan: 24, tilt: 20, arrowPan: 12, arrowTilt: 10 };
const GENTLE = { pan: 8, tilt: 6, arrowPan: 4, arrowTilt: 3 };

/** El primer número de posición libre (la cámara guarda del 1 al 254). Se
 *  salta del 90 al 99: PTZOptics usa algunos para funciones especiales (el
 *  95, por ejemplo, abre el menú en pantalla). */
function nextFreePreset(presets: CameraPreset[]): number {
  const used = new Set(presets.map((p) => p.preset_number));
  for (let n = 1; n <= 254; n++) if ((n < 90 || n > 99) && !used.has(n)) return n;
  return 254;
}

/** `commands.rs` descarta sin avisar una foto de más de 64 KB: se deja margen. */
const MAX_SHOT_CHARS = 60_000;

/** Captura del cuadro (320×180, JPEG) para reconocer la posición en la
 *  cuadrícula: el doble de lo que mide la tarjeta, para que se vea nítida en
 *  pantallas Retina. `null` si no hay video. */
function snapshot(video: HTMLVideoElement | null): string | null {
  if (!video || video.readyState < 2 || !video.videoWidth) return null;
  const W = 320;
  const H = 180;
  const c = document.createElement("canvas");
  c.width = W;
  c.height = H;
  const ctx = c.getContext("2d");
  if (!ctx) return null;
  // Llena el 16:9 aunque el video venga en otra proporción, como se ve.
  const scale = Math.max(W / video.videoWidth, H / video.videoHeight);
  const w = video.videoWidth * scale;
  const h = video.videoHeight * scale;
  ctx.drawImage(video, (W - w) / 2, (H - h) / 2, w, h);
  try {
    // Un cuadro con mucho detalle pesa más: se baja la calidad hasta que quepa.
    for (const quality of [0.8, 0.65, 0.5, 0.35]) {
      const url = c.toDataURL("image/jpeg", quality);
      if (url.length <= MAX_SHOT_CHARS) return url;
    }
    return null;
  } catch {
    return null;
  }
}

/** Empieza así el error de `commands.rs` cuando la cámara rechaza la orden
 *  (casi siempre: tiene encendido su propio seguimiento automático). */
const CANNOT_OBEY = "La cámara no puede obedecer";

/** `shot`: la captura que se va a guardar, tomada al abrir el diálogo para
 *  que se vea antes de guardar. */
type SaveDialog = { target: number | "new"; name: string; shot: string | null };
type ControlNote = { tone: "error" | "ok"; text: string; ownTracking?: boolean };

/** La página se arma de nuevo al cambiar de cámara: así no queda nada de la
 *  anterior (errores, diálogos, teclas apretadas). */
type SideTab = "follow" | "people" | "settings";
type DockTab = "controls" | "presets" | "overview";
/** La pestaña abierta de cada lado, para todas las cámaras de este equipo. */
const sideTabKey = `${PREFIX}side-tab`;
const dockTabKey = `${PREFIX}dock-tab`;
function readTab<T extends string>(key: string, options: readonly T[], fallback: T): T {
  const v = localStorage.getItem(key) as T | null;
  return v && options.includes(v) ? v : fallback;
}

function TabButton({
  id,
  active,
  onSelect,
  title,
  children,
}: {
  id: string;
  active: boolean;
  onSelect: () => void;
  title?: string;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      id={id}
      role="tab"
      aria-selected={active}
      className={active ? "tab tab--active" : "tab"}
      onClick={(e) => {
        onSelect();
        // Si no, las flechas y la barra espaciadora quedan en la pestaña.
        e.currentTarget.blur();
      }}
      title={title}
    >
      {children}
    </button>
  );
}

export function CameraDetailPage() {
  const { id } = useParams<{ id: string }>();
  return id ? <CameraDetail key={id} id={id} /> : null;
}

function CameraDetail({ id }: { id: string }) {
  const navigate = useNavigate();
  const [camera, setCamera] = useState<Camera | null>(null);
  const [cameras, setCameras] = useState<Camera[]>([]);
  const [presets, setPresets] = useState<CameraPreset[]>([]);
  const [trackerOn, setTrackerOn] = useState(false);
  // Encendiéndolo: el botón no se puede volver a tocar (dos toques seguidos
  // lanzaban dos detectores en la 0.3.5).
  const [trackerStarting, setTrackerStarting] = useState(false);
  // El tracker tarda unos segundos en cargar el modelo y abrir el RTSP:
  // "started" llega cuando ya está detectando.
  const [trackerReady, setTrackerReady] = useState(false);
  const [trackerError, setTrackerError] = useState<string | null>(null);
  // Dónde detecta: "la tarjeta gráfica (…)" o "el procesador". Llega con
  // "started"; null mientras no se sabe.
  const [trackerDevice, setTrackerDevice] = useState<string | null>(null);
  const [followError, setFollowError] = useState<string | null>(null);
  const [controlNote, setControlNote] = useState<ControlNote | null>(null);
  const [safePreset, setSafePreset] = useSafePreset(id);
  const [lostAfter, setLostAfter] = useLostAfter(id);
  const [gentle, toggleGentle] = useGentle(id);
  const [guide, saveGuide, setGuideLive] = useFollowGuide(id);
  const [frameGuides, updateFrameGuides, toggleFrameGuides] = useFrameGuides();
  const [saveDialog, setSaveDialog] = useState<SaveDialog | null>(null);
  // Cambiando el orden de las posiciones: las tarjetas muestran flechas y
  // no llevan la cámara.
  const [ordering, setOrdering] = useState(false);
  // Editando una posición (nombre, historial) y ajustando adónde apunta:
  // mientras se ajusta, la página entera sirve para mover la cámara y un
  // aviso sobre el video ofrece «Guardar aquí».
  const [editing, setEditing] = useState<CameraPreset | null>(null);
  const [adjusting, setAdjusting] = useState<CameraPreset | null>(null);
  const [showHelp, setShowHelp] = useState(false);
  const [videoNote, setVideoNote] = useState<string | null>(null);
  const videoEl = useRef<HTMLVideoElement | null>(null);

  const health = useCameraHealth(camera);
  const objects = useTracks(camera?.slug ?? "");
  const follow = useFollowState(camera?.id, camera?.slug);
  const following = follow !== null && follow.state !== "idle";
  const objectsRef = useRef(objects);
  objectsRef.current = objects;
  const followingRef = useRef(following);
  followingRef.current = following;
  const people = usePeopleNames(camera?.slug ?? "", follow);
  const focus = useFocusMode(id, !!camera?.ptz_enabled);
  // Pestañas: a la derecha Seguir, Personas y Ajustes; abajo Controles,
  // Posiciones y Cámara fija (José, 2026-12-20, aprobó las imágenes).
  const [sideTab, setSideTabState] = useState<SideTab>(() =>
    readTab(sideTabKey, ["follow", "people", "settings"] as const, "follow"),
  );
  const setSideTab = useCallback((t: SideTab) => {
    localStorage.setItem(sideTabKey, t);
    setSideTabState(t);
  }, []);
  const togglePeople = useCallback(() => {
    setSideTabState((t) => {
      const next = t === "people" ? "follow" : "people";
      localStorage.setItem(sideTabKey, next);
      return next;
    });
  }, []);
  const [dockTabRaw, setDockTabRaw] = useState<DockTab>(() =>
    readTab(dockTabKey, ["controls", "presets", "overview"] as const, "controls"),
  );
  const changeDockTab = useCallback((t: DockTab) => {
    localStorage.setItem(dockTabKey, t);
    setDockTabRaw(t);
  }, []);
  const [overviewOn, setOverviewOn] = useState(false);
  useEffect(() => {
    api
      .getOverview()
      .then((o) => setOverviewOn(!!o?.enabled))
      .catch(() => setOverviewOn(false));
  }, []);
  const { sizes, change: changeSize, reset: resetSizes, changed: sizesChanged } = usePanelSizes();
  // La posición en la que quedó la cámara al ir a una, hasta que se mueve.
  const [atPreset, setAtPreset] = useState<number | null>(null);
  useEffect(() => {
    if (following) setAtPreset(null);
  }, [following]);
  // La persona sobre la que está el mouse en la lista: su caja se marca.
  const [hovered, setHovered] = useState<number | null>(null);
  // Se perdió y se la espera: la cámara no la está siguiendo todavía.
  const waiting = follow?.state === "waiting";
  // Las cajas grandes (gente cerca) abajo y las pequeñas encima: así se
  // puede tocar a alguien del fondo aunque quede dentro de otra caja.
  const boxes = useMemo(
    () => [...objects].sort((a, b) => b.w * b.h - a.w * a.h),
    [objects],
  );
  const speed = gentle ? GENTLE : SPEED;

  useEffect(() => {
    api.getCamera(id).then((c) => c && setCamera(c));
    api.listPresets(id).then(setPresets);
    api.listCameras().then(setCameras).catch(console.error);
    api.isTrackerRunning(id).then((running) => {
      setTrackerOn(running);
      setTrackerReady(running);
    });
    api
      .trackerDevice(id)
      .then((d) => setTrackerDevice(d ? deviceLabel(d.device, d.gpu) : null))
      .catch(console.error);
  }, [id]);

  const slug = camera?.slug;
  const onTrackerEvent = useCallback(
    (msg: TrackerMessage) => {
      if (msg.camera_slug !== slug) return;
      if (msg.type === "started" || msg.type === "tracks" || msg.type === "detection") {
        setTrackerReady(true);
        setTrackerError(null);
        if (msg.type === "started") setTrackerDevice(deviceLabel(msg.device, msg.gpu));
      } else if (msg.type === "error") {
        setTrackerError(msg.message);
        if (msg.message.includes("Falló la GPU")) setTrackerDevice(deviceLabel("cpu"));
      } else if (msg.type === "stopped") {
        setTrackerOn(false);
        setTrackerReady(false);
        setTrackerDevice(null);
      }
    },
    [slug],
  );
  useTrackerEvents(onTrackerEvent);

  // Los fallos al mover la cámara se ven un momento debajo de los controles.
  // Los de `commands.rs` ya vienen dichos para el operador.
  const reportControl = useCallback((e: unknown) => {
    console.error(e);
    const msg = String(e);
    setControlNote({
      tone: "error",
      text: msg.startsWith("La cámara") ? msg : "La cámara no recibió la orden. Revisa que esté conectada.",
      ownTracking: msg.startsWith(CANNOT_OBEY),
    });
  }, []);
  useEffect(() => {
    if (!controlNote) return;
    const t = setTimeout(() => setControlNote(null), controlNote.ownTracking ? 15000 : 6000);
    return () => clearTimeout(t);
  }, [controlNote]);

  const turnOffOwnTracking = async () => {
    if (!camera) return;
    try {
      await api.cameraOwnTrackingOff(camera.id);
      setControlNote({ tone: "ok", text: "Listo: se apagó el seguimiento propio de la cámara. Vuelve a intentar." });
    } catch (e) {
      console.error(e);
      setControlNote({ tone: "error", text: "No se pudo apagar. Avisa al encargado técnico." });
    }
  };

  // Joystick: la primera orden sale enseguida y las siguientes como mucho
  // cada 60 ms, siempre con la última posición del dedo.
  const pendingMove = useRef<[PtzDirection, number, number] | null>(null);
  const moveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastMoveAt = useRef(0);
  const handleMove = useCallback(
    (direction: PtzDirection | null, panSpeed: number, tiltSpeed: number) => {
      if (!camera) return;
      if (direction === null) {
        pendingMove.current = null;
        if (moveTimer.current) clearTimeout(moveTimer.current);
        moveTimer.current = null;
        api.ptzStop(camera.id).catch(reportControl);
        return;
      }
      setAtPreset(null);
      pendingMove.current = [direction, panSpeed, tiltSpeed];
      const flush = () => {
        moveTimer.current = null;
        const m = pendingMove.current;
        if (!m) return;
        pendingMove.current = null;
        lastMoveAt.current = Date.now();
        api.ptzMove(camera.id, m[0], m[1], m[2]).catch(reportControl);
      };
      const wait = 60 - (Date.now() - lastMoveAt.current);
      if (wait <= 0) flush();
      else if (!moveTimer.current) moveTimer.current = setTimeout(flush, wait);
    },
    [camera, reportControl],
  );

  const handleRelease = useCallback(() => {
    pendingMove.current = null;
    if (moveTimer.current) clearTimeout(moveTimer.current);
    moveTimer.current = null;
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
      if (trackerStarting) return;
      setTrackerError(null);
      setTrackerReady(false);
      setTrackerStarting(true);
      try {
        await api.startTracker(camera.id);
        setTrackerOn(true);
      } catch (e) {
        setTrackerError(String(e));
      } finally {
        setTrackerStarting(false);
      }
    }
  };

  // Si el plano seguro se borró de la lista, no se usa.
  const safe = presets.find((p) => p.preset_number === safePreset) ?? null;

  const changeSafePreset = (value: number | null) => {
    setSafePreset(value);
    // Vale también para quien se está siguiendo ahora.
    if (camera) api.setFollowLostPreset(camera.id, value).catch(console.error);
  };

  // El seguimiento lo usa desde ya y en lo que se siga después.
  const cameraId = camera?.id;
  useEffect(() => {
    if (cameraId) api.setFollowLostAfter(cameraId, lostAfter).catch(console.error);
  }, [cameraId, lostAfter]);

  const startFollow = async (trackId: number) => {
    if (!camera) return;
    setFollowError(null);
    people.operatorActs();
    try {
      await api.followTarget(camera.id, trackId, safe?.preset_number ?? null, guide);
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
  // Siguiendo a un grupo: sus números; a una persona: la suya.
  const members = useMemo(
    () => (follow?.group?.length ? follow.group : follow?.target_id != null ? [follow.target_id] : []),
    [follow],
  );
  const isGroup = (follow?.group?.length ?? 0) > 1;
  // Se puede agregar o quitar gente del encuadre mientras se sigue (no
  // mientras se espera, se busca o se apunta).
  const canGroup = !!camera?.ptz_enabled && follow?.state === "following" && !follow.guided;
  const followed = useMemo(() => {
    if (!following) return undefined;
    const seen = objects.filter((o) => members.includes(o.id));
    if (seen.length <= 1) return seen[0];
    // La caja de todas, como la que sigue `group.rs`.
    const x = Math.min(...seen.map((o) => o.x));
    const y = Math.min(...seen.map((o) => o.y));
    const w = Math.max(...seen.map((o) => o.x + o.w)) - x;
    const h = Math.max(...seen.map((o) => o.y + o.h)) - y;
    return { ...seen[0], id: -1, x, y, w, h };
  }, [following, objects, members]);

  /** Agrega o quita a alguien del encuadre: con dos o más, la cámara las
   *  encuadra juntas y ajusta el zoom para que quepan. */
  const toggleMember = async (trackId: number) => {
    if (!camera) return;
    setFollowError(null);
    const next = members.includes(trackId) ? members.filter((m) => m !== trackId) : [...members, trackId];
    people.operatorActs();
    try {
      await api.followGroup(camera.id, next, safe?.preset_number ?? null, guide);
    } catch (e) {
      setFollowError(String(e));
    }
  };

  const { operatorActs } = people;
  const releaseFollow = useCallback(() => {
    if (!camera) return;
    operatorActs();
    api.releaseTarget(camera.id).catch(console.error);
  }, [camera, operatorActs]);

  /** `slow`: despacio aunque no esté en modo Suave (Shift). */
  const recall = useCallback(
    (p: CameraPreset, slow = false) => {
      if (!camera) return;
      setAtPreset(p.preset_number);
      api.recallPreset(camera.id, p.preset_number, gentle || slow).catch((e) => {
        setAtPreset(null);
        reportControl(e);
      });
    },
    [camera, gentle, reportControl],
  );
  const goHome = useCallback(() => {
    if (!camera) return;
    if (safe) recall(safe);
    else {
      setAtPreset(null);
      api.ptzHome(camera.id).catch(reportControl);
    }
  }, [camera, safe, recall, reportControl]);

  // Por qué se dejó de seguir: queda en el panel y se ve unos segundos
  // sobre el video, donde está mirando el operador.
  const reasonText =
    follow?.state === "idle" && follow.reason ? stopReason(follow.reason, safe?.name ?? null) : null;
  useEffect(() => {
    setVideoNote(reasonText);
    if (!reasonText) return;
    const t = setTimeout(() => setVideoNote(null), 6000);
    return () => clearTimeout(t);
  }, [reasonText]);

  // Atajos de teclado. Se leen por referencia para no rearmarlos (y perder
  // las flechas apretadas) cada vez que cambia algo.
  const live = useRef({
    presets, cameras, following, gentle, releaseFollow, recall, goHome, reportControl, toggleGentle, navigate,
    toggleFrameGuides, togglePeople, setAtPreset,
  });
  live.current = {
    presets, cameras, following, gentle, releaseFollow, recall, goHome, reportControl, toggleGentle, navigate,
    toggleFrameGuides, togglePeople, setAtPreset,
  };
  useEffect(() => {
    if (!camera) return;
    const held = new Set<string>();
    let zooming = false;
    const send = (shift: boolean) => {
      const d = arrowDirection(held);
      const r = live.current.reportControl;
      const s = shift || live.current.gentle ? GENTLE : SPEED;
      if (d) {
        live.current.setAtPreset(null);
        api.ptzMove(camera.id, d, s.arrowPan, s.arrowTilt).catch(r);
      }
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
      if (isTypingOrModal(e)) return;
      // ⌘1…9 (Ctrl en Windows): cambiar de cámara, en el orden de En vivo.
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey) {
        const n = digitOf(e.code);
        const target = n ? live.current.cameras[n - 1] : undefined;
        if (target) {
          e.preventDefault();
          if (target.id !== camera.id) live.current.navigate(`/cameras/${target.id}`);
        }
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (e.key === "Escape") {
        if (live.current.following) live.current.releaseFollow();
        return;
      }
      // Las guías valen también para una cámara que no se mueve.
      if (e.key === "g" || e.key === "G") {
        if (!e.repeat) live.current.toggleFrameGuides();
        return;
      }
      if (e.key === "p" || e.key === "P") {
        if (!e.repeat) live.current.togglePeople();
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
      const n = digitOf(e.code);
      if (e.key === "+" || e.key === "=") {
        zooming = true;
        live.current.setAtPreset(null);
        api.ptzZoomIn(camera.id, live.current.gentle).catch(r);
      } else if (e.key === "-" || e.key === "_") {
        zooming = true;
        live.current.setAtPreset(null);
        api.ptzZoomOut(camera.id, live.current.gentle).catch(r);
      } else if (e.key === "h" || e.key === "H" || e.key === "Home") {
        live.current.goHome();
      } else if (e.key === "s" || e.key === "S") {
        live.current.toggleGentle();
      } else if (n) {
        // Por su lugar en la lista, como el operador las ordenó: la primera
        // es la 1 (lo dice la tarjeta).
        const p = live.current.presets[n - 1];
        if (p) live.current.recall(p, e.shiftKey);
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

  const openSave = () => setSaveDialog({ target: "new", name: "", shot: snapshot(videoEl.current) });
  const retakeShot = () =>
    setSaveDialog((d) => (d ? { ...d, shot: snapshot(videoEl.current) ?? d.shot } : d));

  const savePreset = async () => {
    if (!camera || !saveDialog || !saveDialog.name.trim()) return;
    const num = saveDialog.target === "new" ? nextFreePreset(presets) : saveDialog.target;
    try {
      const p = await api.savePreset(camera.id, num, saveDialog.name.trim(), saveDialog.shot);
      // Encima de una, queda en su lugar; una nueva, al final.
      setPresets((prev) =>
        prev.some((x) => x.preset_number === num)
          ? prev.map((x) => (x.preset_number === num ? p : x))
          : [...prev, p],
      );
      setSaveDialog(null);
    } catch (e) {
      console.error(e);
      const msg = String(e);
      setControlNote({
        tone: "error",
        text: msg.startsWith("La cámara")
          ? `No se guardó la posición. ${msg}`
          : "No se pudo guardar la posición. Revisa que la cámara esté conectada.",
        ownTracking: msg.startsWith(CANNOT_OBEY),
      });
      setSaveDialog(null);
    }
  };

  const reloadPresets = useCallback(() => {
    if (camera) api.listPresets(camera.id).then(setPresets).catch(console.error);
  }, [camera]);

  const startAdjust = (p: CameraPreset) => {
    setEditing(null);
    setAdjusting(p);
    recall(p);
  };

  const saveAdjusted = async () => {
    if (!camera || !adjusting) return;
    try {
      await api.savePreset(camera.id, adjusting.preset_number, adjusting.name, snapshot(videoEl.current));
      setAdjusting(null);
      setAtPreset(adjusting.preset_number);
      reloadPresets();
      setControlNote({ tone: "ok", text: `«${adjusting.name}» quedó apuntando aquí. Lo de antes está en su historial.` });
    } catch (e) {
      const msg = String(e);
      setControlNote({
        tone: "error",
        text: msg.startsWith("La cámara") ? `No se guardó. ${msg}` : "No se pudo guardar la posición.",
        ownTracking: msg.startsWith(CANNOT_OBEY),
      });
    }
  };

  /** Corre la posición `index` un lugar (`delta` -1 antes, +1 después). */
  const movePreset = (index: number, delta: number) => movePresetTo(index, index + delta);

  /** Lleva la posición `from` al lugar `to` (las de en medio se corren). */
  const movePresetTo = (from: number, to: number) => {
    if (!camera || to < 0 || to >= presets.length || from === to) return;
    const next = [...presets];
    const [moved] = next.splice(from, 1);
    next.splice(to, 0, moved);
    setPresets(next);
    api
      .reorderPresets(camera.id, next.map((x) => x.id))
      .then(setPresets)
      .catch((e) => {
        console.error(e);
        setControlNote({ tone: "error", text: "No se pudo guardar el orden de las posiciones." });
        api.listPresets(camera.id).then(setPresets).catch(console.error);
      });
  };

  const presetDrag = useDragOrder(movePresetTo);

  const deletePreset = async (p: CameraPreset) => {
    try {
      await api.deletePreset(p.id);
      setPresets((prev) => prev.filter((x) => x.id !== p.id));
      if (safePreset === p.preset_number) changeSafePreset(null);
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
  // La nueva va al final de la lista: esa es su tecla.
  const nextKey = presets.length + 1;
  const personCount = objects.filter((o) => o.label === "person").length;
  // Una pestaña que ya no está (sin cámara fija, o una cámara que no se
  // mueve) vuelve a Controles.
  const dockTab: DockTab =
    (dockTabRaw === "overview" && !(overviewOn && camera.ptz_enabled)) ||
    (dockTabRaw === "presets" && !camera.ptz_enabled)
      ? "controls"
      : dockTabRaw;

  // Las tarjetas de las posiciones: las mismas en «Posiciones rápidas» y en
  // la pestaña Posiciones. Tocar una lleva la cámara; arrastrarla, la corre.
  const presetItems = presets.map((p, index) => {
    const key = index < 9 ? index + 1 : null;
    const isSafe = safe?.id === p.id;
    const isHere = atPreset === p.preset_number;
    return (
      <div
        key={p.id}
        data-drag-index={index}
        onPointerDown={presetDrag.start(index)}
        className={[
          "preset-item",
          presetDrag.drag?.from === index ? "preset-item--dragging" : "",
          presetDrag.drag && presetDrag.drag.over === index && presetDrag.drag.from !== index
            ? presetDrag.drag.from < index
              ? "preset-item--drop-after"
              : "preset-item--drop-before"
            : "",
        ].join(" ")}
      >
        <button
          className={["preset-card", isSafe ? "preset-card--safe" : "", isHere ? "preset-card--here" : ""].join(" ")}
          draggable={false}
          onClick={(e) => {
            if (presetDrag.consumeClick()) return;
            recall(p, e.shiftKey);
          }}
          title={[
            `Ir a «${p.name}» (arrástrala para cambiar el orden)`,
            key ? `(tecla ${key}; con Shift, despacio)` : "(con Shift, despacio)",
            isSafe ? "· Es el plano seguro" : "",
            isHere ? "· La cámara está aquí" : "",
            p.thumbnail ? "" : "· Sin foto: ve a la posición y guárdala encima para tomarla",
          ]
            .filter(Boolean)
            .join(" ")}
        >
          <span className="preset-card__shot">
            {p.thumbnail ? (
              <img src={p.thumbnail} alt="" draggable={false} />
            ) : (
              <span className="preset-card__none">Sin foto</span>
            )}
            {key && <kbd className="preset-card__key">{key}</kbd>}
            {isSafe && (
              <span className="preset-card__safe" aria-label="(plano seguro)">
                <Icon name="shield" size={13} />
              </span>
            )}
          </span>
          <span className="preset-card__name">
            <span className="preset-card__label">{p.name}</span>
            {isHere ? (
              <span className="preset-card__tag preset-card__tag--here">aquí</span>
            ) : isSafe ? (
              <span className="preset-card__tag">plano seguro</span>
            ) : null}
          </span>
        </button>
        <button
          className="preset-item__edit"
          onClick={() => setEditing(p)}
          title={`Editar «${p.name}»: nombre, adónde apunta e historial`}
          aria-label={`Editar «${p.name}»`}
        >
          <Icon name="edit" size={13} />
        </button>
      </div>
    );
  });
  const orderingItems = presets.map((p, index) => {
    const key = index < 9 ? index + 1 : null;
    return (
      <div key={p.id} className="preset-card preset-card--ordering">
        <span className="preset-card__shot">
          {p.thumbnail ? (
            <img src={p.thumbnail} alt="" draggable={false} />
          ) : (
            <span className="preset-card__none">Sin foto</span>
          )}
          {key && <kbd className="preset-card__key">{key}</kbd>}
        </span>
        <span className="preset-card__order">
          <button
            className="btn btn--small"
            onClick={() => movePreset(index, -1)}
            disabled={index === 0}
            aria-label={`Poner «${p.name}» antes`}
            title="Antes"
          >
            ‹
          </button>
          <span className="preset-card__name">{p.name}</span>
          <button
            className="btn btn--small"
            onClick={() => movePreset(index, 1)}
            disabled={index === presets.length - 1}
            aria-label={`Poner «${p.name}» después`}
            title="Después"
          >
            ›
          </button>
        </span>
      </div>
    );
  });

  return (
    <div className="page">
      <div className="page__header">
        <div className="page__title">
          <Link to="/live" className="btn btn--ghost btn--icon" title="Volver a En vivo" aria-label="Volver a En vivo">
            <Icon name="back" size={18} />
          </Link>
          <h2>{camera.name}</h2>
          {camera.location && <span className="page__subtitle">{camera.location}</span>}
          {health === "no_reply" && (
            <span
              className="badge badge--danger"
              title="No contesta a las órdenes de mover. Revisa que esté encendida y conectada a la red."
            >
              No contesta
            </span>
          )}
        </div>
        <div className="page__actions">
          <FrameGuideControls guides={frameGuides} onChange={updateFrameGuides} onToggle={toggleFrameGuides} />
          {camera.ptz_enabled && (
            <button
              className="btn btn--small toggle"
              aria-pressed={gentle}
              onClick={toggleGentle}
              title="Modo Suave: todo se mueve despacio, para cuando la cámara está al aire (tecla S)"
            >
              Suave <kbd>S</kbd>
            </button>
          )}
          {cameras.length > 1 && (
            <select
              className="camera-switch"
              value={camera.id}
              aria-label="Cambiar de cámara"
              title={`Cambiar de cámara (${MOD_KEY}1…9)`}
              onChange={(e) => navigate(`/cameras/${e.target.value}`)}
            >
              {cameras.map((c, i) => (
                <option key={c.id} value={c.id}>
                  {i < 9 ? `${i + 1} · ` : ""}
                  {c.name}
                </option>
              ))}
            </select>
          )}
        </div>
      </div>

      <div
        className="detail"
        style={{ gridTemplateColumns: `minmax(0, 1fr) auto min(${sizes.side}px, calc(100% - 460px))` }}
      >
        <div className="detail__main">
          <div className="detail__stage">
            <div className="detail__video" id="ptz-stage">
              <WebRtcPlayer slug={camera.slug} videoRef={videoEl} canRestart />
              <FrameGuideLayer guides={frameGuides} />
              {boxes.map((o) => {
                const isTarget = following && members.includes(o.id);
                const kind = o.label === "person" ? null : labelOf(o.label);
                // Su nombre o su número, como en la lista de personas.
                const who = o.label === "person" ? personLabel(people.names, o.id) : kind;
                const tag = isTarget ? `${who} · ${isGroup ? "En grupo" : "Siguiendo"}` : who;
                const chip = canGroup && o.label === "person" && (!isTarget || isGroup);
                return (
                  <Fragment key={o.id}>
                  <button
                    type="button"
                    className={[
                      "track-box",
                      isTarget ? "track-box--followed" : "",
                      following && !waiting && !isTarget && hovered !== o.id ? "track-box--dim" : "",
                      hovered === o.id ? "track-box--hover" : "",
                      o.y < 0.06 ? "track-box--tag-inside" : "",
                    ].join(" ")}
                    style={{
                      left: `${o.x * 100}%`,
                      top: `${o.y * 100}%`,
                      width: `${o.w * 100}%`,
                      height: `${o.h * 100}%`,
                    }}
                    disabled={!camera.ptz_enabled}
                    onClick={(e) =>
                      canGroup && (e.ctrlKey || e.metaKey || e.shiftKey) ? toggleMember(o.id) : startFollow(o.id)
                    }
                    title={isTarget ? tag ?? "Siguiendo" : `Seguir: ${who ?? "persona"}`}
                    aria-label={isTarget ? tag ?? "Siguiendo" : `Seguir: ${who ?? "persona"}`}
                  >
                    {tag && <span className="track-box__tag">{tag}</span>}
                  </button>
                  {chip && (
                    <button
                      type="button"
                      className={`track-chip${isTarget ? " track-chip--remove" : ""}`}
                      style={{ left: `${(o.x + o.w) * 100}%`, top: `${o.y * 100}%` }}
                      onClick={() => toggleMember(o.id)}
                      title={isTarget ? "Quitar del encuadre" : "Agregar al encuadre: la cámara las encuadra juntas"}
                      aria-label={isTarget ? "Quitar del encuadre" : "Agregar al encuadre"}
                    >
                      <Icon name={isTarget ? "minus" : "plus"} size={14} />
                    </button>
                  )}
                  </Fragment>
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
                  active={following && !waiting}
                />
              )}
              {following && follow ? (
                <div className={`video-status video-status--${follow.state}`} role="status">
                  <span className="dot" />
                  {follow.state === "following" ? (
                    <>
                      {isGroup ? `Encuadrando a ${members.length} personas` : "Siguiendo"} · <kbd>Esc</kbd> para soltar
                    </>
                  ) : follow.state === "aiming" ? (
                    <>
                      Apuntando hacia quien tocaste · <kbd>Esc</kbd> para cancelar
                    </>
                  ) : follow.guided ? (
                    "Yendo adonde la ve la cámara fija…"
                  ) : waiting ? (
                    <>
                      Esperando a que vuelva · <kbd>Esc</kbd> para cancelar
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
              {adjusting && (
                <div className="adjust-bar" role="status">
                  <span>
                    Ajustando «{adjusting.name}»: mueve la cámara y el zoom hasta dejarla como quieres.
                  </span>
                  <button className="btn btn--small" onClick={() => setAdjusting(null)}>
                    Cancelar
                  </button>
                  <button className="btn btn--primary btn--small" onClick={saveAdjusted}>
                    Guardar aquí
                  </button>
                </div>
              )}
              {!following && trackerReady && camera.ptz_enabled && boxes.length > 0 && !videoNote && (
                <div className="video-hint">Toca a una persona para que la cámara la siga</div>
              )}
            </div>
          </div>

          <Splitter
            vertical={false}
            value={sizes.dock}
            min={SIZE_LIMITS.dock.min}
            max={SIZE_LIMITS.dock.max}
            grow={-1}
            label="Alto de los controles"
            onChange={(v) => changeSize("dock", v)}
            onReset={() => changeSize("dock", DEFAULT_SIZES.dock)}
          />

          <section className="dock" style={{ height: sizes.dock }} aria-label="Controles de la cámara">
            <div className="tabs" role="tablist" aria-label="Controles de la cámara">
              <TabButton id="dock-controls" active={dockTab === "controls"} onSelect={() => changeDockTab("controls")}>
                Controles
              </TabButton>
              {camera.ptz_enabled && (
                <TabButton id="dock-presets" active={dockTab === "presets"} onSelect={() => changeDockTab("presets")}>
                  Posiciones <span className="badge badge--muted">{presets.length}</span>
                </TabButton>
              )}
              {camera.ptz_enabled && overviewOn && (
                <TabButton id="dock-overview" active={dockTab === "overview"} onSelect={() => changeDockTab("overview")}>
                  Cámara fija
                </TabButton>
              )}
              {dockTab === "presets" && camera.ptz_enabled && (
                <span className="tabs__tools">
                  {!ordering && presets.length > 0 && (
                    <label className="size-slider" title="Tamaño de las fotos">
                      Tamaño
                      <input
                        type="range"
                        min={SIZE_LIMITS.thumb.min}
                        max={SIZE_LIMITS.thumb.max}
                        step={10}
                        value={sizes.thumb}
                        onChange={(e) => changeSize("thumb", Number(e.target.value))}
                        onKeyDown={(e) => e.stopPropagation()}
                        onPointerUp={(e) => e.currentTarget.blur()}
                      />
                    </label>
                  )}
                  {presets.length > 1 && (
                    <button
                      className={ordering ? "btn btn--small btn--primary" : "btn btn--small"}
                      onClick={() => setOrdering((o) => !o)}
                      title={ordering ? "Terminar de ordenar" : "Cambiar el orden con flechas (también puedes arrastrarlas)"}
                    >
                      {ordering ? "Listo" : "Ordenar"}
                    </button>
                  )}
                  {!ordering && (
                    <button
                      className="btn btn--small btn--primary"
                      onClick={openSave}
                      title="Guarda adónde apunta la cámara ahora, con su zoom y una captura"
                    >
                      <Icon name="plus" size={14} /> Guardar posición
                    </button>
                  )}
                </span>
              )}
            </div>

            <div className="dock__body" role="tabpanel" aria-labelledby="dock-controls" hidden={dockTab !== "controls"}>
              {camera.ptz_enabled ? (
                <div className="controls-bar">
                  <div className="controls-bar__ptz">
                    <PtzJoystick
                      onMove={handleMove}
                      onRelease={handleRelease}
                      maxPan={speed.pan}
                      maxTilt={speed.tilt}
                    />
                    <div className="zoom-col">
                      <button
                        className="btn"
                        title="Acercar (tecla +)"
                        onPointerDown={() => {
                          setAtPreset(null);
                          api.ptzZoomIn(camera.id, gentle).catch(reportControl);
                        }}
                        onPointerUp={() => api.ptzZoomStop(camera.id).catch(console.error)}
                        onPointerLeave={() => api.ptzZoomStop(camera.id).catch(console.error)}
                      >
                        <Icon name="plus" /> Acercar
                      </button>
                      <button
                        className="btn"
                        title="Alejar (tecla −)"
                        onPointerDown={() => {
                          setAtPreset(null);
                          api.ptzZoomOut(camera.id, gentle).catch(reportControl);
                        }}
                        onPointerUp={() => api.ptzZoomStop(camera.id).catch(console.error)}
                        onPointerLeave={() => api.ptzZoomStop(camera.id).catch(console.error)}
                      >
                        <Icon name="minus" /> Alejar
                      </button>
                      <button
                        className="btn"
                        title={safe ? `Ir al plano seguro, «${safe.name}» (tecla H)` : "Ir a la posición de inicio (tecla H)"}
                        onClick={goHome}
                      >
                        {safe ? (
                          <>
                            <Icon name="shield" /> Plano seguro
                          </>
                        ) : (
                          <>
                            <Icon name="home" /> Inicio
                          </>
                        )}
                      </button>
                    </div>
                  </div>
                  <div className="controls-bar__sep" />
                  <div className="controls-bar__info">
                    {controlNote && (
                      <div
                        className={controlNote.tone === "error" ? "form-error control-note" : "hint control-note"}
                        role="status"
                      >
                        <span>{controlNote.text}</span>
                        {controlNote.ownTracking && (
                          <button className="btn btn--small" onClick={turnOffOwnTracking}>
                            Apagar su seguimiento
                          </button>
                        )}
                      </div>
                    )}
                    {presets.length > 0 ? (
                      <>
                        <div className="quick-presets__head">
                          <span className="section-label">Posiciones rápidas</span>
                          <button className="btn btn--ghost btn--small" onClick={() => changeDockTab("presets")}>
                            Ver todas
                          </button>
                        </div>
                        <div className="preset-grid preset-grid--strip">{presetItems}</div>
                      </>
                    ) : (
                      <button className="preset-empty" onClick={openSave}>
                        <Icon name="snap" size={22} />
                        Mueve la cámara a un buen plano y guárdalo: queda con su captura para encontrarlo después.
                      </button>
                    )}
                  </div>
                </div>
              ) : (
                <p className="no-ptz">Esta cámara no se puede mover desde la app.</p>
              )}
            </div>

            {camera.ptz_enabled && (
              <div
                className="dock__body presets-panel"
                role="tabpanel"
                aria-labelledby="dock-presets"
                hidden={dockTab !== "presets"}
              >
                {ordering && (
                  <p className="field__hint">
                    Usa las flechas para correr cada posición. La primera queda en la tecla 1, la segunda en la 2…
                    También puedes arrastrarlas sin entrar aquí.
                  </p>
                )}
                {presets.length > 0 ? (
                  <div
                    className="preset-grid preset-grid--big"
                    style={{ gridTemplateColumns: `repeat(auto-fill, minmax(${sizes.thumb}px, 1fr))` }}
                  >
                    {ordering ? orderingItems : presetItems}
                  </div>
                ) : (
                  <button className="preset-empty" onClick={openSave}>
                    <Icon name="snap" size={22} />
                    Mueve la cámara a un buen plano y guárdalo: queda con su captura para encontrarlo después.
                  </button>
                )}
              </div>
            )}

            {camera.ptz_enabled && overviewOn && (
              <div className="dock__body" role="tabpanel" aria-labelledby="dock-overview" hidden={dockTab !== "overview"}>
                <OverviewPanel
                  camera={camera}
                  follow={follow}
                  trackerOn={trackerOn}
                  lostPreset={safe?.preset_number ?? null}
                  guide={guide}
                  onPointSaved={() => {
                    // Lo de ahora, no lo de cuando se tocó «Guardar punto».
                    if (followingRef.current) return;
                    const o = centeredPerson(objectsRef.current, guide);
                    if (o) startFollow(o.id);
                  }}
                />
              </div>
            )}
          </section>
        </div>

        <Splitter
          vertical
          value={sizes.side}
          min={SIZE_LIMITS.side.min}
          max={SIZE_LIMITS.side.max}
          grow={-1}
          label="Ancho del panel de la derecha"
          onChange={(v) => changeSize("side", v)}
          onReset={() => changeSize("side", DEFAULT_SIZES.side)}
        />

        <div className="detail__side side">
          <div className="tabs" role="tablist" aria-label="Seguimiento y ajustes">
            <TabButton id="side-follow" active={sideTab === "follow"} onSelect={() => setSideTab("follow")}>
              Seguir
            </TabButton>
            <TabButton
              id="side-people"
              active={sideTab === "people"}
              onSelect={() => setSideTab("people")}
              title="Quienes ve el detector, con su número o su nombre (tecla P)"
            >
              Personas {trackerOn && <span className="badge badge--muted">{personCount}</span>}
            </TabButton>
            <TabButton id="side-settings" active={sideTab === "settings"} onSelect={() => setSideTab("settings")}>
              Ajustes
            </TabButton>
          </div>

          <div className="side__body" role="tabpanel" aria-labelledby="side-follow" hidden={sideTab !== "follow"}>
            <div className="panel__head">
              <h3>Seguir personas</h3>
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
                  <li>
                    Si alguien se cruza, espera a que reaparezca (los segundos de «Esperar antes del plano
                    seguro»; más si se quedó junto a otra persona). Si no vuelve, va al plano seguro y la
                    espera: al verla de nuevo, la reconoce por la ropa y la sigue sola.
                  </li>
                  <li>
                    Para encuadrar a varias personas juntas, sigue a una y toca el + en la caja de las demás
                    (o {MOD_KEY} + clic). La cámara las mantiene en cuadro y ajusta el zoom para que quepan; el −
                    quita a alguien. Si tocas el zoom, desde ahí lo manejas tú.
                  </li>
                  <li>
                    La pestaña «Personas» (tecla P) lista a quienes ve el detector, con el número que sale en su caja.
                    Toca el nombre para ponerle uno propio («Pastor», «Coro»), que sale en el video en lugar
                    del número. Desde ahí sigues a alguien, lo agregas al encuadre con + o le quitas el
                    seguimiento con «Dejar de seguir». Al pasar el mouse por la lista se marca su caja. Los
                    nombres duran mientras el detector esté encendido: al apagarlo se borran, porque los
                    números vuelven a empezar.
                  </li>
                  <li>Mover la cámara a mano (joystick, Inicio o una posición) deja de seguir; el zoom no.</li>
                  <li>
                    El plano seguro es la posición a la que va la cámara con Inicio, con «Toma segura» y si
                    pierde de vista a quien sigue.
                  </li>
                  <li>Con la cámara al aire, enciende «Suave»: todo se mueve despacio.</li>
                  <li>
                    «Guías» (tecla G) pone tercios, cuadrícula, centro, márgenes seguros y reglas sobre el
                    video, para encuadrar. Solo las ves tú: no salen en la transmisión ni en la foto de las
                    posiciones. La flecha de al lado elige cuáles se ven.
                  </li>
                  <li>
                    Si hay una cámara fija (en Cámaras) y esta cámara está calibrada con ella, al perder a
                    alguien va adonde la ve la cámara fija, y se le puede apuntar tocando a alguien en la vista
                    general.
                  </li>
                </ul>
                <dl className="shortcuts">
                  {SHORTCUTS.map(([keys, what]) => (
                    <div key={what} style={{ display: "contents" }}>
                      <dt>
                        {keys.map((k, i) => (
                          <kbd key={`${k}${i}`}>{k}</kbd>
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
                <button
                  className="btn btn--primary btn--big btn--block"
                  onClick={toggleTracker}
                  disabled={trackerStarting}
                >
                  <Icon name="play" /> {trackerStarting ? "Encendiendo…" : "Detectar personas"}
                </button>
              </>
            ) : following && follow ? (
              <div className={`follow-box follow-box--${follow.state}`}>
                <div className="follow-box__state">
                  <span className="dot" />
                  {follow.state === "following"
                    ? isGroup
                      ? `Encuadrando a ${members.length} personas`
                      : "Siguiendo"
                    : follow.state === "aiming"
                      ? "Apuntando…"
                      : follow.guided
                        ? "Yendo adonde la ve la cámara fija…"
                        : waiting
                      ? "Esperando a que vuelva"
                      : "Buscando…"}
                </div>
                {canGroup && (
                  <p className="follow-box__note">
                    {isGroup
                      ? "La cámara las mantiene juntas en cuadro y ajusta el zoom. Con + y − en sus cajas, o en «Personas», agregas o quitas personas."
                      : "Para encuadrar a varias personas juntas, toca el + en la caja de las demás o en «Personas»."}
                  </p>
                )}
                {waiting && (
                  <p className="follow-box__note">
                    {safe ? `Se perdió de vista y la cámara fue a «${safe.name}». ` : "Se perdió de vista. "}
                    Si vuelve a aparecer, la reconoce por la ropa y la sigue sola. Con alguien vestido
                    parecido cerca, no la sigue: tócala.
                  </p>
                )}
                <button className="btn btn--big btn--block" onClick={releaseFollow}>
                  {waiting || follow.state === "aiming" ? "Cancelar" : "Soltar"} <kbd>Esc</kbd>
                </button>
              </div>
            ) : trackerReady && !problem ? (
              <div className="status-line status-line--ok" role="status">
                <span className="dot" /> Detector listo
                {trackerDevice && <span className="muted">· usa {trackerDevice}</span>}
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

            {camera.ptz_enabled && <div className="section-label">Si lo pierde</div>}

            {camera.ptz_enabled && presets.length > 0 && (
              <label className="field">
                Plano seguro
                <select
                  value={safe?.preset_number ?? ""}
                  onChange={(e) => {
                    changeSafePreset(e.target.value === "" ? null : Number(e.target.value));
                    // Si no, las flechas cambiarían la lista en vez de mover la cámara.
                    e.currentTarget.blur();
                  }}
                >
                  <option value="">Ninguno (se queda quieta)</option>
                  {presets.map((p) => (
                    <option key={p.id} value={p.preset_number}>
                      {p.name}
                    </option>
                  ))}
                </select>
                <span className="field__hint">
                  Adónde va con Inicio, con «Toma segura» y si pierde de vista a quien sigue.
                </span>
              </label>
            )}

            {camera.ptz_enabled && (
              <label className="field">
                Esperar antes del plano seguro
                <select
                  value={lostAfter}
                  onChange={(e) => {
                    setLostAfter(Number(e.target.value));
                    e.currentTarget.blur();
                  }}
                >
                  {LOST_AFTER_CHOICES.map((s) => (
                    <option key={s} value={s}>
                      {s} segundos
                    </option>
                  ))}
                </select>
                <span className="field__hint">
                  Cuánto tiempo sin ver a quien sigue antes de ir al plano seguro. Si dejó de verse junto a otra
                  persona, espera más (hasta 30 segundos), porque seguramente sigue ahí.
                </span>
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
          </div>

          <div className="side__body" role="tabpanel" aria-labelledby="side-people" hidden={sideTab !== "people"}>
            {trackerOn ? (
              <PeoplePanel
                embedded
                people={objects.filter((o) => o.label === "person")}
                members={following ? members : []}
                waitingFor={people.waitingFor}
                names={people.names}
                canMove={!!camera.ptz_enabled}
                canGroup={canGroup}
                onRename={people.rename}
                onFollow={startFollow}
                onAdd={toggleMember}
                onRemove={toggleMember}
                onReleaseAll={releaseFollow}
                onForgetNames={people.forgetAll}
                onHover={setHovered}
              />
            ) : (
              <>
                <p className="panel__lead">
                  Enciende el detector para ver aquí a cada persona con su número, ponerle nombre, seguirla o
                  dejar de seguirla.
                </p>
                <button
                  className="btn btn--primary btn--block"
                  onClick={toggleTracker}
                  disabled={trackerStarting}
                >
                  <Icon name="play" /> {trackerStarting ? "Encendiendo…" : "Detectar personas"}
                </button>
              </>
            )}
          </div>

          <div className="side__body" role="tabpanel" aria-labelledby="side-settings" hidden={sideTab !== "settings"}>
            {camera.ptz_enabled && (
              <div className="field">
                <label htmlFor="focus-mode">Enfoque</label>
                <div className="focus-row">
                  <select
                    id="focus-mode"
                    value={focus.mode}
                    onChange={(e) => {
                      focus.change(e.target.value as FocusMode);
                      e.currentTarget.blur();
                    }}
                  >
                    <option value="auto">Automático (como viene la cámara)</option>
                    <option value="stable">Automático estable</option>
                    <option value="fixed">Fijo</option>
                  </select>
                  {focus.mode === "fixed" && (
                    <button className="btn btn--small" onClick={focus.now} title="Enfocar una vez ahora">
                      Enfocar
                    </button>
                  )}
                </div>
                <span className="field__hint">
                  {focus.mode === "stable"
                    ? "Busca foco solo con cambios grandes: no se pone a regularse por cualquier cosa que pase delante o al mover el zoom."
                    : focus.mode === "fixed"
                      ? "No busca foco solo. Enfoca una vez cada vez que termina el zoom (tuyo o del seguimiento), y con «Enfocar»."
                      : "La cámara busca foco sola todo el tiempo. Si se pone a regularse y pierde el foco, prueba «Automático estable»."}
                </span>
                {focus.error && <span className="form-error">{focus.error}</span>}
              </div>
            )}

            <div className="field">
              <span>Tamaño de los paneles</span>
              <span className="field__hint">
                Arrastra las barritas entre el video, los controles y este panel para darle más lugar a lo que
                uses. El tamaño de las fotos se cambia en Posiciones. Se guardan en este equipo.
              </span>
              <button className="btn btn--small" onClick={resetSizes} disabled={!sizesChanged}>
                Volver a los tamaños de fábrica
              </button>
            </div>

            <div className="field">
              <span>Atajos de teclado</span>
              <dl className="shortcuts">
                {SHORTCUTS.map(([keys, what]) => (
                  <div key={what} style={{ display: "contents" }}>
                    <dt>
                      {keys.map((k, i) => (
                        <kbd key={`${k}${i}`}>{k}</kbd>
                      ))}
                    </dt>
                    <dd>{what}</dd>
                  </div>
                ))}
              </dl>
            </div>
          </div>
        </div>
      </div>

      {editing && (
        <PresetEditor
          preset={presets.find((x) => x.preset_number === editing.preset_number) ?? editing}
          isSafe={safe?.preset_number === editing.preset_number}
          onClose={() => setEditing(null)}
          onChanged={reloadPresets}
          onAdjust={startAdjust}
          onDelete={(p) => {
            setEditing(null);
            deletePreset(p);
          }}
        />
      )}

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
          <div className="save-shot">
            {saveDialog.shot ? (
              <img src={saveDialog.shot} alt="Captura de la posición que se va a guardar" />
            ) : (
              <span className="save-shot__none">
                No llega el video: la posición se guarda sin captura.
              </span>
            )}
            <button
              className="btn btn--small save-shot__retake"
              onClick={retakeShot}
              title="Toma la captura otra vez, por si la cámara todavía se movía"
            >
              <Icon name="snap" size={14} /> Volver a tomar
            </button>
          </div>
          <p className="hint">
            {replacing
              ? `Reemplaza la posición y la captura de «${replacing.name}» por lo que ve la cámara ahora.`
              : "Guarda adónde apunta la cámara ahora, con su zoom y esta captura."}
          </p>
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
                  setSaveDialog({ ...saveDialog, target: v, name: p ? p.name : saveDialog.name });
                }}
              >
                <option value="new">
                  Una posición nueva{nextKey <= 9 ? ` (tecla ${nextKey})` : ""}
                </option>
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
