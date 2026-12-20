import { useCallback, useEffect, useRef, useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";
import type { FollowState, TrackerMessage } from "../types";

/**
 * Nombres que el operador les pone a las personas que ve el detector
 * (José, 2026-12-20: «identificándolas por algún número o ID o por nombre,
 * que sea custom el nombre también»).
 *
 * Van por cámara y por el número que el detector le da a cada caja. Ese
 * número solo vale mientras el detector corre (al volver a encenderlo
 * empieza otra vez desde 1), así que los nombres viven en memoria y se
 * borran cuando el detector de esa cámara arranca o se detiene; no van a la
 * copia de seguridad.
 *
 * Si el detector le cambia el número a alguien que se sigue (la reconoce por
 * la ropa con otro número, ver `group.rs` y `autotrack.rs`), el nombre pasa
 * al número nuevo: `carryNames`.
 */

export const MAX_NAME = 24;

type Names = ReadonlyMap<number, string>;

const EMPTY: Names = new Map();
const stores = new Map<string, Names>();
const subscribers = new Set<() => void>();
let listening = false;

function notify() {
  subscribers.forEach((f) => f());
}

function set(slug: string, names: Names) {
  if (names.size === 0) stores.delete(slug);
  else stores.set(slug, names);
  notify();
}

/** Una sola vez para toda la app: aunque la página de la cámara esté
 *  cerrada, un detector que vuelve a arrancar no hereda nombres viejos. */
function ensureListener() {
  if (listening) return;
  listening = true;
  listen<TrackerMessage>("tracker-event", (event) => {
    const msg = event.payload;
    if ((msg.type === "started" || msg.type === "stopped") && stores.has(msg.camera_slug)) {
      set(msg.camera_slug, EMPTY);
    }
  }).catch(() => {
    // Sin Tauri (la interfaz sola en el navegador) no hay eventos.
    listening = false;
  });
}

/** Limpia un nombre: sin espacios de más y a lo más `MAX_NAME` letras. */
export function cleanName(raw: string): string {
  return raw.replace(/\s+/g, " ").trim().slice(0, MAX_NAME);
}

/** Cómo se llama en pantalla: su nombre o su número. */
export function personLabel(names: Names, id: number): string {
  return names.get(id) ?? `#${id}`;
}

/** Lo que importa del estado de seguimiento para pasar nombres. */
export interface FollowSnapshot {
  state: FollowState["state"];
  target: number | null;
  group: number[];
}

export function snapshotOf(f: FollowState | null): FollowSnapshot | null {
  return f ? { state: f.state, target: f.target_id, group: f.group ?? [] } : null;
}

/**
 * Los nombres después de que el seguimiento pasó de `prev` a `next` sin que
 * el operador hiciera nada: si a alguien que se seguía le cambió el número,
 * su nombre pasa al número nuevo. `lost` es el número de la persona que se
 * esperaba (mientras se espera, el estado no lo trae).
 *
 * Devuelve `names` tal cual si no hay nada que pasar.
 */
export function carryNames(
  names: Names,
  prev: FollowSnapshot | null,
  next: FollowSnapshot,
  lost: number | null,
): Names {
  if (!prev || names.size === 0) return names;
  let out: Map<number, string> | null = null;
  const move = (from: number, to: number) => {
    const name = (out ?? names).get(from);
    if (name === undefined || from === to || (out ?? names).has(to)) return;
    out ??= new Map(names);
    out.delete(from);
    out.set(to, name);
  };
  // Un grupo: `group.rs` cambia el número en su lugar, sin mover a nadie.
  if (prev.group.length > 1 && next.group.length === prev.group.length) {
    prev.group.forEach((id, i) => move(id, next.group[i]));
    return out ?? names;
  }
  // Una persona: el número cambió siguiéndola, o volvió después de esperarla.
  if (next.group.length === 0 && next.target !== null && prev.group.length === 0) {
    const before = prev.target ?? (prev.state === "waiting" || prev.state === "searching" ? lost : null);
    if (before !== null) move(before, next.target);
  }
  return out ?? names;
}

/**
 * Los nombres de las personas de una cámara, y cómo cambiarlos. `follow` es
 * el estado de seguimiento de la cámara, para pasar el nombre cuando el
 * detector le cambia el número a quien se sigue. Antes de que el operador
 * cambie a quién se sigue hay que llamar `operatorActs`: ese cambio no es
 * el mismo número que cambió.
 */
export function usePeopleNames(slug: string, follow: FollowState | null) {
  useEffect(ensureListener, []);
  const subscribe = useCallback((f: () => void) => {
    subscribers.add(f);
    return () => {
      subscribers.delete(f);
    };
  }, []);
  const names = useSyncExternalStore(subscribe, () => stores.get(slug) ?? EMPTY);

  const prev = useRef<FollowSnapshot | null>(null);
  const lost = useRef<number | null>(null);
  const operatorAt = useRef(0);

  useEffect(() => {
    const next = snapshotOf(follow);
    if (!next) return;
    const byOperator = Date.now() - operatorAt.current < OPERATOR_WINDOW_MS;
    if (byOperator) {
      operatorAt.current = 0;
      lost.current = null;
    } else {
      const current = stores.get(slug) ?? EMPTY;
      const carried = carryNames(current, prev.current, next, lost.current);
      if (carried !== current) set(slug, carried);
    }
    // A quién se esperaba: el número que tenía antes de perderse.
    if (next.target !== null) lost.current = next.target;
    else if (next.state === "idle" || next.state === "aiming") lost.current = null;
    prev.current = next;
  }, [follow, slug]);

  const operatorActs = useCallback(() => {
    operatorAt.current = Date.now();
    lost.current = null;
  }, []);

  const rename = useCallback(
    (id: number, raw: string) => {
      const name = cleanName(raw);
      const current = stores.get(slug) ?? EMPTY;
      if ((current.get(id) ?? "") === name) return;
      const out = new Map(current);
      if (name) {
        // Dos personas con el mismo nombre no se distinguen: se lo quita a
        // la otra.
        for (const [k, v] of out) if (k !== id && v.toLocaleLowerCase() === name.toLocaleLowerCase()) out.delete(k);
        out.set(id, name);
      } else out.delete(id);
      set(slug, out);
    },
    [slug],
  );

  const forgetAll = useCallback(() => set(slug, EMPTY), [slug]);

  // Mientras se espera a una persona, el estado no trae su número: es el
  // último que tuvo (lo anota el efecto de arriba antes de que se pierda).
  const waitingFor = follow?.state === "waiting" && !follow.group?.length ? lost.current : null;

  return { names, rename, forgetAll, operatorActs, waitingFor };
}

/** Cuánto vale el aviso de `operatorActs`: lo que tarda en llegar el estado
 *  nuevo después de tocar algo. */
const OPERATOR_WINDOW_MS = 1500;
