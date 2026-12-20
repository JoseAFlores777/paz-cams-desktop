import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  GRID_CHOICES,
  SAFE_ACTION,
  SAFE_TITLE,
  divisions,
  gridLines,
  readFrameGuides,
  rulerTicks,
  saveFrameGuides,
} from "../lib/frameGuides";
import type { FrameGuides } from "../lib/frameGuides";
import { Icon } from "./Icon";

/** Las guías de encuadre de este equipo, guardadas al cambiar. */
export function useFrameGuides() {
  const [value, setValue] = useState<FrameGuides>(readFrameGuides);
  const update = useCallback((change: Partial<FrameGuides>) => {
    setValue((v) => {
      const next = { ...v, ...change };
      saveFrameGuides(next);
      return next;
    });
  }, []);
  const toggle = useCallback(() => {
    setValue((v) => {
      const next = { ...v, on: !v.on };
      saveFrameGuides(next);
      return next;
    });
  }, []);
  return [value, update, toggle] as const;
}

const pct = (f: number) => `${f * 100}%`;

/** Las guías sobre el video. No toman el mouse: se sigue tocando a las
 *  personas a través de ellas. Van debajo de las cajas y del cuadro guía. */
export function FrameGuideLayer({ guides }: { guides: FrameGuides }) {
  const ticks = useMemo(rulerTicks, []);
  if (!guides.on) return null;
  const fine = gridLines(guides.grid, guides.thirds, guides.center);
  const thirds = guides.thirds ? divisions(3) : [];
  return (
    <div className="frame-guides" aria-hidden="true" data-testid="frame-guides">
      {fine.map((p) => (
        <Line key={`gv${p}`} dir="v" at={p} kind="grid" />
      ))}
      {fine.map((p) => (
        <Line key={`gh${p}`} dir="h" at={p} kind="grid" />
      ))}
      {thirds.map((p) => (
        <Line key={`tv${p}`} dir="v" at={p} kind="thirds" />
      ))}
      {thirds.map((p) => (
        <Line key={`th${p}`} dir="h" at={p} kind="thirds" />
      ))}
      {guides.center && (
        <>
          <Line dir="v" at={0.5} kind="center" />
          <Line dir="h" at={0.5} kind="center" />
          <div className="frame-guides__cross" />
        </>
      )}
      {guides.safe && (
        <>
          <div className="frame-guides__safe" style={{ inset: pct(SAFE_ACTION) }}>
            <span>Acción</span>
          </div>
          <div className="frame-guides__safe frame-guides__safe--title" style={{ inset: pct(SAFE_TITLE) }}>
            <span>Títulos</span>
          </div>
        </>
      )}
      {guides.rulers &&
        (["top", "bottom", "left", "right"] as const).map((side) => (
          <div key={side} className={`frame-guides__ruler frame-guides__ruler--${side}`}>
            {ticks.map((t) => (
              <span
                key={t.at}
                className={`frame-guides__tick frame-guides__tick--${t.size}`}
                style={side === "top" || side === "bottom" ? { left: pct(t.at) } : { top: pct(t.at) }}
              >
                {t.label && (side === "top" || side === "left") && <em>{t.label}</em>}
              </span>
            ))}
          </div>
        ))}
    </div>
  );
}

function Line({ dir, at, kind }: { dir: "v" | "h"; at: number; kind: "grid" | "thirds" | "center" }) {
  return (
    <div
      className={`frame-guides__line frame-guides__line--${dir} frame-guides__line--${kind}`}
      style={dir === "v" ? { left: pct(at) } : { top: pct(at) }}
    />
  );
}

interface ControlProps {
  guides: FrameGuides;
  onChange: (change: Partial<FrameGuides>) => void;
  onToggle: () => void;
}

/** Botón «Guías» de la cabecera (tecla G) y, al lado, la lista de cuáles
 *  se ven. */
export function FrameGuideControls({ guides, onChange, onToggle }: ControlProps) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);

  // Se cierra con un clic afuera o con Esc (sin soltar a quien se sigue).
  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    return () => document.removeEventListener("pointerdown", onDown);
  }, [open]);

  const check = (key: "thirds" | "center" | "safe" | "rulers", label: string, hint?: string) => (
    <label className="guides-menu__option" title={hint}>
      <input
        type="checkbox"
        checked={guides[key]}
        onChange={(e) => onChange({ [key]: e.target.checked, on: true })}
      />
      {label}
    </label>
  );

  return (
    <div
      className="guides-control"
      ref={box}
      onKeyDown={(e) => {
        if (e.key === "Escape" && open) {
          e.stopPropagation();
          setOpen(false);
        }
      }}
    >
      <button
        className="btn btn--small toggle guides-control__main"
        aria-pressed={guides.on}
        onClick={onToggle}
        title="Guías de encuadre sobre el video: solo las ves tú, no salen en la transmisión (tecla G)"
      >
        <Icon name="grid" size={14} /> Guías <kbd>G</kbd>
      </button>
      <button
        className="btn btn--small guides-control__more"
        aria-expanded={open}
        aria-haspopup="true"
        aria-label="Elegir qué guías se ven"
        title="Elegir qué guías se ven"
        onClick={() => setOpen((v) => !v)}
      >
        <Icon name="chevron" size={14} />
      </button>
      {open && (
        <div className="guides-menu" role="group" aria-label="Qué guías se ven">
          {check("thirds", "Tercios")}
          <div className="guides-menu__option guides-menu__option--grid">
            <span>Cuadrícula</span>
            <div className="segmented" role="group" aria-label="Cuadrícula">
              {GRID_CHOICES.map((n) => (
                <button
                  key={n}
                  type="button"
                  className="segmented__item"
                  aria-pressed={guides.grid === n}
                  onClick={() => onChange({ grid: n, on: true })}
                  title={n ? `Cuadrícula de ${n} × ${n}` : "Sin cuadrícula"}
                >
                  {n ? `${n}×${n}` : "No"}
                </button>
              ))}
            </div>
          </div>
          {check("center", "Centro")}
          {check("safe", "Márgenes seguros", "Lo que se ve en cualquier pantalla: acción (93%) y títulos (90%)")}
          {check("rulers", "Reglas en los bordes", "Marcas cada 2.5% del cuadro, con el porcentaje cada 10%")}
          <p className="guides-menu__note">Solo se ven aquí: no salen en la transmisión.</p>
        </div>
      )}
    </div>
  );
}
