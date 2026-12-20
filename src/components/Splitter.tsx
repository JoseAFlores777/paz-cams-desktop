import { useRef } from "react";

/**
 * La barrita que se arrastra para cambiar el tamaño de un panel. `vertical`
 * separa izquierda y derecha (cambia un ancho); si no, arriba y abajo (un
 * alto). `grow` dice hacia dónde crece lo que se ajusta: -1 si crece al
 * arrastrar hacia la izquierda o hacia arriba (el panel está a la derecha o
 * abajo de la barrita). Doble clic: su tamaño de fábrica. Con el foco en la
 * barrita, las flechas también la corren.
 */
export function Splitter({
  vertical,
  value,
  min,
  max,
  grow,
  label,
  onChange,
  onReset,
}: {
  vertical: boolean;
  value: number;
  min: number;
  max: number;
  grow: 1 | -1;
  label: string;
  onChange: (v: number) => void;
  onReset: () => void;
}) {
  const start = useRef<{ at: number; value: number } | null>(null);
  const pos = (e: React.PointerEvent) => (vertical ? e.clientX : e.clientY);

  return (
    <div
      className={`splitter splitter--${vertical ? "v" : "h"}`}
      role="separator"
      aria-orientation={vertical ? "vertical" : "horizontal"}
      aria-label={label}
      aria-valuenow={value}
      aria-valuemin={min}
      aria-valuemax={max}
      tabIndex={0}
      title={`${label}: arrástrala. Doble clic, tamaño de fábrica.`}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        try {
          e.currentTarget.setPointerCapture(e.pointerId);
        } catch {
          // Sin captura sigue funcionando mientras el mouse esté encima.
        }
        start.current = { at: pos(e), value };
      }}
      onPointerMove={(e) => {
        const s = start.current;
        if (!s) return;
        onChange(s.value + grow * (pos(e) - s.at));
      }}
      onPointerUp={(e) => {
        start.current = null;
        if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
      }}
      onPointerCancel={() => (start.current = null)}
      onDoubleClick={onReset}
      onKeyDown={(e) => {
        const back = vertical ? "ArrowLeft" : "ArrowUp";
        const fwd = vertical ? "ArrowRight" : "ArrowDown";
        if (e.key !== back && e.key !== fwd) return;
        // Que las flechas no muevan también la cámara.
        e.preventDefault();
        e.stopPropagation();
        const step = (e.key === fwd ? 1 : -1) * (e.shiftKey ? 64 : 16);
        onChange(value + grow * step);
      }}
    >
      <span className="splitter__grip" />
    </div>
  );
}
