import { useCallback, useEffect, useRef, useState } from "react";

/** Cuánto hay que mover el mouse (px) para que cuente como arrastrar y no
 *  como un clic. */
const DRAG_FROM = 6;

/**
 * Ordenar una lista arrastrando (José, 2026-12-20: «agrega drag and drop
 * para el orden de las posiciones»). Con eventos de puntero y no con el
 * arrastrar de HTML: en Windows, Tauri se queda con esos eventos (para
 * soltar archivos en la ventana) y nunca llegan a la página.
 *
 * Cada elemento lleva `data-drag-index` y `onPointerDown={start(i)}`.
 * `consumeClick()` dice si el clic que sigue es el final de un arrastre
 * (y no debe hacer lo de siempre, como ir a la posición).
 */
export function useDragOrder(onMove: (from: number, to: number) => void) {
  const [drag, setDrag] = useState<{ from: number; over: number | null } | null>(null);
  const pending = useRef<{ index: number; x: number; y: number } | null>(null);
  const dragging = useRef<{ from: number; over: number | null } | null>(null);
  const justDragged = useRef(false);
  const moveRef = useRef(onMove);
  moveRef.current = onMove;

  useEffect(() => {
    const indexAt = (x: number, y: number): number | null => {
      const el = document.elementFromPoint(x, y)?.closest("[data-drag-index]");
      const v = el?.getAttribute("data-drag-index");
      return v == null ? null : Number(v);
    };
    const onMovePtr = (e: PointerEvent) => {
      const p = pending.current;
      if (!p) return;
      if (!dragging.current) {
        if (Math.hypot(e.clientX - p.x, e.clientY - p.y) < DRAG_FROM) return;
        dragging.current = { from: p.index, over: p.index };
      }
      const over = indexAt(e.clientX, e.clientY);
      if (over !== dragging.current.over) {
        dragging.current = { ...dragging.current, over };
      }
      setDrag({ ...dragging.current });
    };
    const onUp = () => {
      const d = dragging.current;
      pending.current = null;
      dragging.current = null;
      setDrag(null);
      if (d) {
        justDragged.current = true;
        // El clic llega justo después de soltar: lo deja pasar de largo.
        window.setTimeout(() => (justDragged.current = false), 300);
        if (d.over !== null && d.over !== d.from) moveRef.current(d.from, d.over);
      }
    };
    const onCancel = () => {
      pending.current = null;
      dragging.current = null;
      setDrag(null);
    };
    window.addEventListener("pointermove", onMovePtr);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("blur", onCancel);
    return () => {
      window.removeEventListener("pointermove", onMovePtr);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("blur", onCancel);
    };
  }, []);

  const start = useCallback(
    (index: number) => (e: React.PointerEvent) => {
      if (e.button !== 0) return;
      pending.current = { index, x: e.clientX, y: e.clientY };
    },
    [],
  );
  const consumeClick = useCallback(() => justDragged.current, []);

  return { drag, start, consumeClick };
}
