import { useRef } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";
import type { FollowGuide } from "../types";

/** El de fábrica: la zona de siempre (±12% del ancho, ±25% del alto). Igual
 *  que `Guide::default()` en `autotrack.rs`. */
export const DEFAULT_GUIDE: FollowGuide = { x: 0.38, y: 0.25, w: 0.24, h: 0.5 };
/** Más chico, la cámara no pararía nunca. Igual que `GUIDE_MIN`. */
const MIN = 0.1;
/** Qué tan cerca del centro cuenta como centrado (fracción del video).
 *  Igual que `CENTERED_X` y `CENTERED_Y` en `autotrack.rs`: el círculo del
 *  centro mide eso, así que la cámara deja el punto amarillo dentro. */
const CENTERED = { x: 0.02, y: 0.04 };

type Mode = "move" | "nw" | "ne" | "sw" | "se";

const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), hi);

/** Lo deja dentro del cuadro y no más chico que el mínimo. */
export function clampGuide(g: FollowGuide): FollowGuide {
  if (![g.x, g.y, g.w, g.h].every(Number.isFinite)) return DEFAULT_GUIDE;
  const w = clamp(g.w, MIN, 1);
  const h = clamp(g.h, MIN, 1);
  return { x: clamp(g.x, 0, 1 - w), y: clamp(g.y, 0, 1 - h), w, h };
}

/** El cuadro después de arrastrar (dx, dy, en fracciones del video) desde
 *  la etiqueta (mover) o desde una esquina (cambiar el tamaño). */
function dragged(start: FollowGuide, mode: Mode, dx: number, dy: number): FollowGuide {
  if (mode === "move") return clampGuide({ ...start, x: start.x + dx, y: start.y + dy });
  let left = start.x;
  let top = start.y;
  let right = start.x + start.w;
  let bottom = start.y + start.h;
  if (mode === "nw" || mode === "sw") left = clamp(left + dx, 0, right - MIN);
  if (mode === "ne" || mode === "se") right = clamp(right + dx, left + MIN, 1);
  if (mode === "nw" || mode === "ne") top = clamp(top + dy, 0, bottom - MIN);
  if (mode === "sw" || mode === "se") bottom = clamp(bottom + dy, top + MIN, 1);
  return { x: left, y: top, w: right - left, h: bottom - top };
}

interface Props {
  guide: FollowGuide;
  /** Mientras se arrastra. */
  onChange: (g: FollowGuide) => void;
  /** Al soltar el mouse. */
  onCommit: (g: FollowGuide) => void;
  /** El punto que se sigue (pecho o centro), si se ve. */
  aim: { x: number; y: number } | null;
  /** Si se está siguiendo a alguien. Si no, el cuadro se ve tenue y se
   *  puede acomodar para el próximo seguimiento. */
  active: boolean;
}

/** Cuadro guía sobre el video, con su centro marcado. Solo la etiqueta y
 *  las esquinas toman el mouse: por dentro se puede seguir tocando a otra
 *  persona. */
export function GuideBox({ guide, onChange, onCommit, aim, active }: Props) {
  const drag = useRef<{
    mode: Mode;
    x0: number;
    y0: number;
    start: FollowGuide;
    rect: DOMRect;
    last: FollowGuide;
  } | null>(null);

  const down = (mode: Mode) => (e: ReactPointerEvent<HTMLElement>) => {
    const area = e.currentTarget.closest(".detail__video");
    if (!area) return;
    e.preventDefault();
    e.stopPropagation();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = {
      mode,
      x0: e.clientX,
      y0: e.clientY,
      start: guide,
      rect: area.getBoundingClientRect(),
      last: guide,
    };
  };
  const move = (e: ReactPointerEvent<HTMLElement>) => {
    const d = drag.current;
    if (!d) return;
    d.last = dragged(d.start, d.mode, (e.clientX - d.x0) / d.rect.width, (e.clientY - d.y0) / d.rect.height);
    onChange(d.last);
  };
  const up = () => {
    const d = drag.current;
    if (!d) return;
    drag.current = null;
    // Un clic sin arrastrar no cambia nada: no se manda ni se guarda.
    const moved = (["x", "y", "w", "h"] as const).some((k) => Math.abs(d.last[k] - d.start[k]) > 0.0005);
    if (moved) onCommit(d.last);
  };
  const handlers = (mode: Mode) => ({
    onPointerDown: down(mode),
    onPointerMove: move,
    onPointerUp: up,
    onPointerCancel: up,
  });

  const inside =
    aim !== null &&
    aim.x >= guide.x &&
    aim.x <= guide.x + guide.w &&
    aim.y >= guide.y &&
    aim.y <= guide.y + guide.h;
  const center = { x: guide.x + guide.w / 2, y: guide.y + guide.h / 2 };
  const centered =
    aim !== null &&
    Math.abs(aim.x - center.x) <= CENTERED.x &&
    Math.abs(aim.y - center.y) <= CENTERED.y;

  return (
    <>
      <div
        className={[
          "guide-box",
          active ? "" : "guide-box--idle",
          aim && !inside ? "guide-box--out" : "",
        ].join(" ")}
        style={{
          left: `${guide.x * 100}%`,
          top: `${guide.y * 100}%`,
          width: `${guide.w * 100}%`,
          height: `${guide.h * 100}%`,
        }}
      >
        <span
          className="guide-box__tag"
          title="Arrastra para mover el cuadro guía"
          {...handlers("move")}
        >
          ✥ Cuadro guía
        </span>
        {(["nw", "ne", "sw", "se"] as const).map((c) => (
          <span
            key={c}
            className={`guide-box__handle guide-box__handle--${c}`}
            title="Arrastra para cambiar el tamaño"
            {...handlers(c)}
          />
        ))}
      </div>
      <span
        className={[
          "guide-center",
          active ? "" : "guide-center--idle",
          centered ? "guide-center--on" : "",
        ].join(" ")}
        style={{
          left: `${center.x * 100}%`,
          top: `${center.y * 100}%`,
          width: `${CENTERED.x * 200}%`,
          height: `${CENTERED.y * 200}%`,
        }}
        aria-hidden
      />
      {aim && (
        <span
          className="aim-dot"
          style={{ left: `${aim.x * 100}%`, top: `${aim.y * 100}%` }}
          aria-hidden
        />
      )}
    </>
  );
}
