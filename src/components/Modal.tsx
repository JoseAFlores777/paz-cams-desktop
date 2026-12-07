import { useEffect, useId, useRef } from "react";
import type { ReactNode } from "react";

interface Props {
  title: string;
  onClose: () => void;
  children: ReactNode;
  /** Botones de abajo a la derecha. */
  actions: ReactNode;
  wide?: boolean;
}

/** Ventana encima de la página. Se cierra con Esc o con sus botones; un clic
 *  afuera no la cierra, para no perder lo escrito. Mientras está abierta, los
 *  atajos de la página de cámara no hacen nada (ver `isTypingOrModal`). */
export function Modal({ title, onClose, children, actions, wide }: Props) {
  const titleId = useId();
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  // Foco adentro al abrir (el primer campo, o la ventana), y de vuelta
  // donde estaba al cerrar.
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    const first = box.current?.querySelector<HTMLElement>(
      "input:not([disabled]), select, textarea",
    );
    (first ?? box.current)?.focus();
    return () => before?.focus?.();
  }, []);

  return (
    <div className="modal-bg">
      <div
        ref={box}
        className={`modal${wide ? " modal--wide" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
      >
        <h3 id={titleId}>{title}</h3>
        {children}
        <div className="modal__actions">{actions}</div>
      </div>
    </div>
  );
}

/** Si una tecla es para un campo o una ventana abierta, y no un atajo. */
export function isTypingOrModal(e: KeyboardEvent): boolean {
  if (document.querySelector('[aria-modal="true"]')) return true;
  const t = e.target as HTMLElement | null;
  if (!t) return false;
  return (
    t.isContentEditable ||
    ["INPUT", "SELECT", "TEXTAREA"].includes(t.tagName)
  );
}
