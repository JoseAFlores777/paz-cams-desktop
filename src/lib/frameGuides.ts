import { PREFIX } from "./settings";

/** Guías de encuadre sobre el video de la página de la cámara (José,
 *  2026-12-20: «cuadrículas como guía y reglas, para colocar opcionalmente
 *  mientras está transmitiendo en vivo»). Solo se dibujan en la interfaz:
 *  la app no manda video a la transmisión (eso sale de la cámara), así que
 *  nunca salen al aire. Valen para todas las cámaras de este equipo. */
export interface FrameGuides {
  /** Mostrarlas u ocultarlas (tecla G). Lo demás es cuáles se ven. */
  on: boolean;
  /** Las dos líneas de cada tercio. */
  thirds: boolean;
  /** Cuadrícula fina: en cuántas partes iguales se corta cada lado; 0, sin. */
  grid: number;
  /** Cruz que pasa por el centro del cuadro. */
  center: boolean;
  /** Márgenes seguros: acción (93%) y títulos (90%), lo que se ve en
   *  cualquier pantalla. */
  safe: boolean;
  /** Reglas con marcas arriba y a la izquierda (y marcas abajo y a la
   *  derecha), en porcentaje del cuadro. */
  rulers: boolean;
}

export const frameGuidesKey = `${PREFIX}frame-guides`;

/** Al apretar G la primera vez: tercios, centro y reglas. */
export const DEFAULT_FRAME_GUIDES: FrameGuides = {
  on: false,
  thirds: true,
  grid: 0,
  center: true,
  safe: false,
  rulers: true,
};

/** Lo que se puede elegir en la cuadrícula fina. */
export const GRID_CHOICES = [0, 4, 6, 8, 12] as const;

/** Márgenes seguros (SMPTE ST 2046-1): fracción del cuadro que queda fuera
 *  de cada lado. */
export const SAFE_ACTION = 0.035;
export const SAFE_TITLE = 0.05;

export function readFrameGuides(): FrameGuides {
  try {
    const raw = localStorage.getItem(frameGuidesKey);
    if (raw) return cleanFrameGuides(JSON.parse(raw));
  } catch {
    // Ajuste dañado: los de fábrica.
  }
  return DEFAULT_FRAME_GUIDES;
}

export function saveFrameGuides(g: FrameGuides) {
  localStorage.setItem(frameGuidesKey, JSON.stringify(g));
}

/** Lo que venga de localStorage o de una copia, con lo que falte o no
 *  sirva tomado de los de fábrica. */
export function cleanFrameGuides(v: unknown): FrameGuides {
  const o = (v && typeof v === "object" ? v : {}) as Record<string, unknown>;
  const flag = (k: keyof FrameGuides) =>
    typeof o[k] === "boolean" ? (o[k] as boolean) : (DEFAULT_FRAME_GUIDES[k] as boolean);
  const grid = (GRID_CHOICES as readonly number[]).includes(o.grid as number)
    ? (o.grid as number)
    : DEFAULT_FRAME_GUIDES.grid;
  return {
    on: flag("on"),
    thirds: flag("thirds"),
    grid,
    center: flag("center"),
    safe: flag("safe"),
    rulers: flag("rulers"),
  };
}

/** Dónde van las líneas que cortan un lado en `n` partes iguales, sin los
 *  bordes (fracciones de 0 a 1). */
export function divisions(n: number): number[] {
  if (!Number.isInteger(n) || n < 2) return [];
  return Array.from({ length: n - 1 }, (_, i) => (i + 1) / n);
}

/** Las líneas de la cuadrícula fina que no coinciden con las de los
 *  tercios ni con el centro, si esos se dibujan aparte (así no se pintan
 *  dos veces más fuertes). */
export function gridLines(n: number, thirds: boolean, center: boolean): number[] {
  const skip: number[] = [];
  if (thirds) skip.push(1 / 3, 2 / 3);
  if (center) skip.push(0.5);
  return divisions(n).filter((p) => !skip.some((s) => Math.abs(s - p) < 1e-6));
}

export interface Tick {
  /** Fracción del lado (0 a 1). */
  at: number;
  /** 2 cada 10%, 1 cada 5%, 0 cada 2.5%. */
  size: 0 | 1 | 2;
  /** El número que se escribe (solo en las de 10%, sin 0 ni 100). */
  label?: string;
}

/** Marcas de una regla: cada 2.5% del lado, más largas cada 5% y cada 10%,
 *  con el porcentaje escrito en las de 10%. */
export function rulerTicks(): Tick[] {
  const ticks: Tick[] = [];
  for (let i = 1; i < 40; i++) {
    const size = i % 4 === 0 ? 2 : i % 2 === 0 ? 1 : 0;
    const pct = i * 2.5;
    ticks.push({ at: pct / 100, size, label: size === 2 ? String(pct) : undefined });
  }
  return ticks;
}
